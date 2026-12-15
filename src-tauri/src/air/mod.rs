//! Эфир: приложение пушит состояние, страница его рисует.
//!
//! Этот модуль — только транспорт. Ни одна сцена, ни один переход и ни одно
//! правило подбора сюда не попадают: их считает пульт, потому что все доменные
//! данные уже лежат на его стороне, а `payload` приходит собранным. Отсюда
//! следствие, ради которого так и сделано: новая сцена не требует правок в Rust.
//!
//! Разведено две вещи, каждая за своей границей:
//!
//! - [`hub`] — состояние и рассылка. Знает про задержку и про то, что видят зрители.
//! - [`server`] — локальный сервер: страница и WebSocket. Слушает только петлю.
//!
//! Наружу интернета эфир не выходит вовсе: страницу открывает OBS на этой же
//! машине, а к зрителям она попадает уже видеопотоком. Быстрый туннель отсюда
//! убран — на машине с перехватывающим прокси канал данных Cloudflare не
//! проходит ни по QUIC, ни по TCP, а ссылка при этом выдаётся.
//!
//! [`lobby`] стоит отдельно: это источник данных, а не транспорт.

pub mod hub;
pub mod lobby;
pub mod server;
pub mod state;

use std::sync::Arc;

use tauri::AppHandle;
use tokio::sync::Mutex;

use crate::error::{AppError, Result};
use crate::state::AppState;
use hub::AirHub;
use state::{AirState, AirStatus, LobbyStatus};

/// Один эфир на приложение. Второй запуск занимает существующий: две трансляции
/// одного турнира с одной машины — это два расходящихся состояния.
#[derive(Default)]
pub struct AirSlot(Mutex<Option<Session>>);

pub struct Session {
    pub tournament_id: i64,
    pub hub: Arc<AirHub>,
    pub started_at: String,
    server: server::Running,
}

impl Session {
    /// Адрес для OBS. Он же единственный: сервер слушает только петлю.
    pub fn local_url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.server.port)
    }
}

impl AirSlot {
    pub async fn status(&self) -> Result<AirStatus> {
        let guard = self.0.lock().await;
        let Some(session) = guard.as_ref() else {
            return Ok(offline());
        };
        Ok(AirStatus {
            live: true,
            tournament_id: Some(session.tournament_id),
            port: session.server.port,
            local_url: session.local_url(),
            started_at: Some(session.started_at.clone()),
            aired: Some(session.hub.aired().await),
            lobby: None,
        })
    }

    /// Поднимает эфир.
    pub async fn start(
        &self,
        app: &AppHandle,
        tournament_id: i64,
        tournament: String,
    ) -> Result<AirStatus> {
        let mut guard = self.0.lock().await;
        if guard.is_some() {
            return Err(AppError::Other(
                "Эфир уже идёт. Останови его, чтобы начать другой.".into(),
            ));
        }

        let started_at = crate::db::now_iso();
        let air = AirState::initial(tournament, started_at.clone());
        let hub = AirHub::new(air);
        let server = server::start(app, hub.clone()).await?;

        *guard = Some(Session {
            tournament_id,
            hub,
            started_at,
            server,
        });
        drop(guard);

        self.status().await
    }

    pub async fn stop(&self) -> Result<AirStatus> {
        let mut guard = self.0.lock().await;
        if let Some(mut session) = guard.take() {
            // Сначала прощаемся со зрителями, потом гасим: иначе они получат
            // обрыв связи вместо «эфир окончен».
            session.hub.close("Эфир окончен").await;
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;

            session.server.stop();
        }
        drop(guard);
        self.status().await
    }

    /// Новый кадр. Стек слоёв целиком: обычно один слой, при врезке два.
    pub async fn scene(
        &self,
        layers: Vec<state::Layer>,
        theme: Option<serde_json::Value>,
    ) -> Result<()> {
        self.with(|s| {
            let hub = s.hub.clone();
            async move { hub.push_scene(layers, theme).await }
        })
        .await
    }

    pub async fn patch(&self, layer: String, payload: serde_json::Value) -> Result<()> {
        self.with(|s| {
            let hub = s.hub.clone();
            async move { hub.push_patch(layer, payload).await }
        })
        .await
    }

    // ─────────────────────────────────────────────────────────────── лобби

    /// Общая обёртка: действие имеет смысл только при живом эфире.
    async fn with<F, Fut>(&self, work: F) -> Result<()>
    where
        F: FnOnce(&Session) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let guard = self.0.lock().await;
        let Some(session) = guard.as_ref() else {
            return Err(AppError::Other("Эфир не запущен".into()));
        };
        let fut = work(session);
        drop(guard);
        fut.await;
        Ok(())
    }
}

/// Эфир не запущен. Отдельная структура вместо `Option` в ответе: пульт рисует
/// один и тот же блок, а не два разных состояния.
fn offline() -> AirStatus {
    AirStatus {
        live: false,
        tournament_id: None,
        port: 0,
        local_url: String::new(),
        started_at: None,
        aired: None,
        lobby: None,
    }
}

/// Опрос лобби живёт отдельно от эфира.
///
/// Раньше он был частью сессии эфира, и из этого росли все беды привязки:
/// без запущенного эфира привязать лобби было нельзя, остановка эфира рвала
/// сбор статистики на середине матча, а перезапуск приложения забывал про
/// привязку совсем. Турнирная статистика — данные матча, а не кадра, поэтому
/// её источник больше не зависит от того, идёт ли трансляция.
#[derive(Default)]
pub struct LobbySlot(Mutex<std::collections::BTreeMap<i64, lobby::Running>>);

impl LobbySlot {
    pub async fn snapshot(&self, state: &AppState, match_id: i64) -> Result<Option<lobby::LobbyUpdate>> {
        let guard = self.0.lock().await;
        let Some(running) = guard.get(&match_id).filter(|r| r.is_alive()) else {
            return Ok(None);
        };
        let room = state.db.with(|conn| Ok(crate::db::air::binding(conn, match_id)?))?;
        Ok((room == Some(running.room_id)).then(|| running.snapshot.clone()))
    }

    pub async fn status(&self) -> Option<LobbyStatus> {
        let guard = self.0.lock().await;
        guard.values().find(|l| l.is_alive()).map(|l| LobbyStatus {
            match_id: l.match_id,
            room_id: l.room_id,
            polling: l.is_alive(),
        })
    }

    pub async fn polling(&self, match_id: i64) -> bool {
        self.0.lock().await.get(&match_id).is_some_and(lobby::Running::is_alive)
    }

    /// После восстановления снимка или возобновления турнира привязки
    /// могут появиться без вызова команды set_match_lobby.
    pub async fn sync(&self, app: &AppHandle, state: &Arc<AppState>) -> Result<()> {
        self.change(app, state, || Ok(()), false).await
    }

    /// Не даём сетевому ответу вклиниться между сменой базы/привязки
    /// и заменой задач. При восстановлении базы даже совпавшие ID могут
    /// обозначать другой матч.
    pub async fn change<T>(
        &self,
        app: &AppHandle,
        state: &Arc<AppState>,
        edit: impl FnOnce() -> Result<T>,
        reset: bool,
    ) -> Result<T> {
        let mut guard = self.0.lock().await;
        let result = edit()?;
        let active = state.db.with(|conn| Ok(crate::db::air::active_lobbies(conn)?))?;
        guard.retain(|id, task| !reset && active.contains(&(*id, task.room_id)) && task.is_alive());
        for (id, room) in active {
            guard.entry(id).or_insert_with(|| lobby::start(app, Arc::clone(state), id, room));
        }
        Ok(result)
    }

    /// Поднимает опрос. Повторный вызов с тем же матчем и лобби ничего
    /// не перезапускает: экран матча и пульт эфира могут просить об этом
    /// одновременно, а второй опрос тратил бы тот же бюджет запросов.
    pub async fn start(
        &self,
        app: &AppHandle,
        state: Arc<AppState>,
        match_id: i64,
        room_id: i64,
    ) -> Result<()> {
        if room_id <= 0 {
            return Err(AppError::Other(
                "номер лобби — это число из адреса матча osu!".into(),
            ));
        }
        let mut guard = self.0.lock().await;
        let bound = state.db.with(|conn| Ok(crate::db::air::binding(conn, match_id)?))?;
        if bound != Some(room_id) {
            return Err(AppError::Other("Матч остановлен или лобби изменилось".into()));
        }
        guard.retain(|_, task| task.is_alive());
        if guard.get(&match_id).is_some_and(|l| l.room_id == room_id) {
            return Ok(());
        }
        guard.insert(match_id, lobby::start(app, state, match_id, room_id));
        Ok(())
    }

    /// Останавливает опрос. `match_id` — страховка от гонки: экран прошлого
    /// матча не должен гасить опрос нового.
    pub async fn stop(&self, match_id: Option<i64>) -> Result<()> {
        let mut guard = self.0.lock().await;
        if let Some(id) = match_id {
            guard.remove(&id);
        } else {
            guard.clear();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stopping_one_lobby_keeps_the_other_polling() {
        let slot = LobbySlot::default();
        for id in [1, 2] {
            slot.0.lock().await.insert(id, lobby::Running {
                match_id: id, room_id: 100 + id,
                snapshot: lobby::LobbyUpdate::pending(id, 100 + id),
                task: tokio::spawn(std::future::pending()),
            });
        }
        assert!(slot.polling(1).await && slot.polling(2).await);
        slot.stop(Some(1)).await.unwrap();
        assert!(!slot.polling(1).await && slot.polling(2).await);
        slot.stop(None).await.unwrap();
        assert!(slot.status().await.is_none());
    }
}
