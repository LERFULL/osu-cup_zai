//! Локальный сервер эфира: HTTP отдаёт страницу зрителя, WebSocket — состояние.
//!
//! Порт свободный, выбирается при старте. Слушаем только петлю: страницу
//! открывает OBS на этой же машине, и больше никто. Ни кода доступа, ни счёта
//! зрителей поэтому нет — считать некого, закрывать не от кого.
//!
//! В portable-сборке и установщике сервер берёт страницу прямо из EXE.
//! При разработке отдачей исходников занимается Vite.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use tauri::AppHandle;
use tokio::sync::{broadcast, watch};

use super::hub::AirHub;
use super::state::Wire;
use crate::error::{AppError, Result};

/// Порт Vite из `vite.config.ts`. Держать в двух местах плохо, но зависимости
/// у Rust от конфига сборки нет, а расхождение видно сразу — страница не откроется.
const DEV_ORIGIN: &str = "http://localhost:5180";

/// Пинг раз в 20 секунд: сокет, умерший без кадра закрытия, иначе висел бы
/// до таймаута TCP.
const PING_EVERY: Duration = Duration::from_secs(20);

/// Откуда брать файлы страницы зрителя.
#[derive(Clone)]
enum WebRoot {
    Embedded(Arc<HashMap<String, axum::body::Bytes>>),
    /// Пропуск на сервер разработки.
    Dev(Arc<reqwest::Client>),
}

#[derive(Clone)]
struct Ctx {
    hub: Arc<AirHub>,
    root: WebRoot,
    closed: watch::Receiver<bool>,
}

/// Поднятый сервер: порт и способ его погасить.
pub struct Running {
    pub port: u16,
    stop: watch::Sender<bool>,
}

impl Running {
    /// Гасит сервер. Открытые соединения закрываются сами: зритель уже получил
    /// сообщение «эфир окончен» и держит последний кадр.
    pub fn stop(&mut self) {
        let _ = self.stop.send(true);
    }
}

/// Поднимает сервер на свободном порту и возвращает его номер.
pub async fn start(app: &AppHandle, hub: Arc<AirHub>) -> Result<Running> {
    serve(resolve_root(app)?, hub).await
}

async fn serve(root: WebRoot, hub: Arc<AirHub>) -> Result<Running> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| AppError::Other(format!("Порт для эфира не занялся: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| AppError::Other(format!("Порт для эфира не читается: {e}")))?
        .port();

    let (stop, mut closed) = watch::channel(false);
    let ctx = Ctx {
        closed: closed.clone(),
        hub: hub.clone(),
        root,
    };

    let router = Router::new()
        .route("/air", get(ws_handler))
        .fallback(get(page_handler))
        .with_state(ctx);

    tokio::spawn(async move {
        let served = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                loop {
                    tokio::select! {
                        _ = closed.changed() => break,
                        _ = tokio::time::sleep(PING_EVERY) => hub.ping(),
                    }
                }
            })
            .await;
        if let Err(e) = served {
            // Упавший сервер молчать не должен: пульт покажет это строкой.
            eprintln!("эфир: сервер остановился — {e}");
        }
    });

    Ok(Running { port, stop })
}

// ────────────────────────────────────────────────────────────── WebSocket

async fn ws_handler(State(ctx): State<Ctx>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| serve_viewer(socket, ctx))
}

async fn serve_viewer(socket: WebSocket, mut ctx: Ctx) {
    let mut rx = ctx.hub.subscribe();
    let (mut sink, mut stream) = socket.split();

    // Снимок — первое, что видит подключившийся: он попадает ровно туда,
    // где все остальные.
    let snapshot = Wire::Snapshot {
        state: ctx.hub.aired().await,
    };
    let mut alive = sink
        .send(Message::Text(snapshot.encode().into()))
        .await
        .is_ok();

    while alive {
        tokio::select! {
            _ = ctx.closed.changed() => break,
            outgoing = rx.recv() => match outgoing {
                Ok(text) => {
                    alive = sink.send(Message::Text(text.into())).await.is_ok();
                }
                // Зритель отстал от рассылки. Догонять нечем и незачем:
                // снимок дешевле и приводит его к тому же кадру, что у всех.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let snapshot = Wire::Snapshot { state: ctx.hub.aired().await };
                    alive = sink.send(Message::Text(snapshot.encode().into())).await.is_ok();
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            incoming = stream.next() => match incoming {
                // Зритель ничего не присылает, кроме ответов на пинг.
                Some(Ok(Message::Close(_))) | None => break,
                Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
        }
    }
}

// ─────────────────────────────────────────────────────────── страница

async fn page_handler(State(ctx): State<Ctx>, uri: Uri) -> Response {
    match &ctx.root {
        WebRoot::Embedded(files) => {
            let path = match uri.path() {
                "/" => "/air.html",
                path => path,
            };
            match files.get(path) {
                Some(bytes) => (
                    [(header::CONTENT_TYPE, mime_of(Path::new(path)))],
                    bytes.clone(),
                )
                    .into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
        WebRoot::Dev(http) => from_dev(http, &uri).await,
    }
}

/// Пропуск на сервер разработки. Нужен ровно для того, чтобы эфир можно было
/// смотреть, не собирая приложение: адрес и туннель при этом настоящие.
async fn from_dev(http: &reqwest::Client, uri: &Uri) -> Response {
    let tail = match uri.path() {
        "/" => "/air.html".to_string(),
        path => match uri.query() {
            Some(q) => format!("{path}?{q}"),
            None => path.to_string(),
        },
    };

    let Ok(resp) = http.get(format!("{DEV_ORIGIN}{tail}")).send().await else {
        return (
            StatusCode::BAD_GATEWAY,
            "страница эфира не собрана, а сервер разработки не отвечает",
        )
            .into_response();
    };

    let status = resp.status();
    let ct = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let Ok(body) = resp.bytes().await else {
        return (
            StatusCode::BAD_GATEWAY,
            "ответ сервера разработки не дочитался",
        )
            .into_response();
    };

    (status, [(header::CONTENT_TYPE, ct)], body).into_response()
}

/// Тип по расширению. Без него браузер не исполнит модуль и не покажет шрифт.
fn mime_of(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => "application/octet-stream",
    }
}

/// Не подставляем index.html вместо отсутствующего ресурса. В итераторе
/// Tauri лежат сжатые байты, поэтому берём из него только имена.
fn embedded(
    names: impl Iterator<Item = String>,
    get: impl Fn(&str) -> Option<Vec<u8>>,
) -> Result<WebRoot> {
    let mut files = HashMap::new();
    for name in names.filter(|s| s == "/air.html" || s.starts_with("/assets/")) {
        if let Some(bytes) = get(&name) {
            files.insert(name, axum::body::Bytes::from(bytes));
        }
    }
    if !files.contains_key("/air.html") {
        return Err(AppError::Other("В сборке нет страницы зрителя".into()));
    }
    Ok(WebRoot::Embedded(Arc::new(files)))
}

fn resolve_root(app: &AppHandle) -> Result<WebRoot> {
    resolve_with(|| {
        let assets = app.asset_resolver();
        embedded(assets.iter().map(|(key, _)| key.into_owned()), |key| {
            assets
                .get(key.to_owned())
                .map(|asset| asset.bytes().to_vec())
        })
    })
}

// Tauri CLI включает tauri/custom-protocol у зависимости напрямую.
// Локальная фича custom-protocol при этом может остаться выключенной.
fn resolve_with(load_assets: impl FnOnce() -> Result<WebRoot>) -> Result<WebRoot> {
    if tauri::is_dev() {
        Ok(WebRoot::Dev(Arc::new(reqwest::Client::new())))
    } else {
        load_assets()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::air::state::AirState;
    use tokio_tungstenite::connect_async;

    #[tokio::test]
    async fn viewer_gets_http_snapshot_updates_and_shutdown() {
        let root = embedded(
            ["/air.html", "/index.html", "/assets/air.js"]
                .into_iter()
                .map(str::to_owned),
            |key| Some(key.as_bytes().to_vec()),
        )
        .unwrap();
        let hub = AirHub::new(AirState::initial("Кубок".into(), "2026-01-01".into()));
        let mut server = serve(root, hub.clone()).await.unwrap();
        let addr = format!("127.0.0.1:{}", server.port);
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        for (path, expected, mime) in [
            ("/?obs=1", "/air.html", "text/html"),
            ("/assets/air.js", "/assets/air.js", "text/javascript"),
        ] {
            let response = client
                .get(format!("http://{addr}{path}"))
                .send()
                .await
                .unwrap();
            assert!(response.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with(mime));
            assert_eq!(response.text().await.unwrap(), expected);
        }
        assert_eq!(
            client
                .get(format!("http://{addr}/index.html"))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );

        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut ws, _) = connect_async(format!("ws://{addr}/air")).await.unwrap();
            let snapshot = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let value: serde_json::Value = serde_json::from_str(&snapshot).unwrap();
            assert_eq!(value["kind"], "snapshot");
            assert_eq!(value["state"]["air"]["tournament"], "Кубок");
            hub.push_patch("idle".into(), serde_json::json!({"score": 2}))
                .await;
            assert!(ws
                .next()
                .await
                .unwrap()
                .unwrap()
                .into_text()
                .unwrap()
                .contains("patch"));
            hub.close("Готово").await;
            assert!(ws
                .next()
                .await
                .unwrap()
                .unwrap()
                .into_text()
                .unwrap()
                .contains("closed"));
            server.stop();
            assert!(!matches!(
                ws.next().await,
                Some(Ok(tokio_tungstenite::tungstenite::Message::Text(_)))
            ));
        })
        .await
        .expect("viewer connection did not shut down");
    }

    #[cfg(not(dev))]
    #[test]
    fn portable_contains_viewer_and_referenced_assets() {
        let context: tauri::Context<tauri::Wry> = tauri::generate_context!();
        let assets = context.assets();
        let WebRoot::Embedded(files) = resolve_with(|| {
            embedded(assets.iter().map(|(k, _)| k.into_owned()), |key| {
                assets.get(&key.into()).map(|v| v.into_owned())
            })
        })
        .unwrap() else {
            panic!("packaged viewer must work without the Vite dev server")
        };
        let html = std::str::from_utf8(&files["/air.html"]).unwrap();
        assert!(html.contains("id=\"air\""));
        let mut references = 0;
        for path in html.split('"').filter(|p| p.starts_with("/assets/")) {
            assert!(!files[path].is_empty(), "{path}");
            references += 1;
        }
        assert!(references >= 2, "expected JS and CSS in viewer HTML");
    }
}
