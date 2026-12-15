//! Опрос мультиплеерного лобби osu!.
//!
//! Судья остаётся основным источником: баны, пики и победителя ставит он, и без
//! интернета матч идёт как раньше. Лобби добавляет к этому настоящие цифры —
//! очки, точность, комбо — и подсказывает, какая карта играется прямо сейчас.
//!
//! ## Ловушка курсора `?after=`
//!
//! Событие игры создаётся в момент **старта** карты. Когда карта заканчивается,
//! нового события не появляется: `end_time` и массив `scores` дописываются в то
//! же самое событие. А `?after=<id>` отдаёт только события со `id` строго больше
//! курсора. Значит наивное «запомнил `latest_event_id`, опрашиваю с него» даёт
//! опрос, который **никогда не покажет ни одного результата карты**.
//!
//! Поэтому курсор держится позади события той игры, результатов которой у нас
//! ещё нет, и сдвигается только после того, как скоры собраны.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::db::air::{LobbyGameSave, LobbyScoreSave};
use crate::osu::{MatchDto, MatchGameDto};
use crate::state::AppState;

/// Пока матч идёт — раз в 5 секунд. Это 12 запросов в минуту.
const POLL_EVERY: Duration = Duration::from_secs(5);

/// После серий неудач темп падает: за минуту связи не становится лучше,
/// а лимит запросов дороже.
const ERROR_EVERY: Duration = Duration::from_secs(30);

/// Сколько опросов подряд с ошибкой — повод сбавить темп.
const ERROR_STREAK: u32 = 4;

/// Одна карта из лобби в том виде, в каком её ждёт эфир.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LobbyGame {
    pub game_id: i64,
    pub beatmap_id: Option<i64>,
    pub beatmapset_id: Option<i64>,
    /// «Исполнитель — название [сложность]», если карта пришла вместе с игрой.
    pub title: Option<String>,
    pub start_time: Option<String>,
    /// `None` — карта играется прямо сейчас.
    pub end_time: Option<String>,
    pub mods: Vec<String>,
    /// Длина без учёта мода: пересчёт под мод делает страница той же формулой,
    /// что и карточка карты.
    pub total_length: Option<i64>,
    /// Пусто, пока карта не кончилась: живого счёта во время карты API не даёт.
    pub scores: Vec<LobbyScore>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LobbyScore {
    /// Сопоставление с игроком турнира идёт по нему: в лобби ник может быть другим.
    pub user_id: Option<i64>,
    pub total_score: i64,
    pub accuracy: Option<f64>,
    pub max_combo: Option<i64>,
    pub passed: bool,
    pub rank: Option<String>,
    pub mods: Vec<String>,
    pub great: Option<i64>,
    pub ok: Option<i64>,
    pub meh: Option<i64>,
    pub miss: Option<i64>,
}

/// Участник лобби. Нужен для крайнего случая «игрок зашёл под другим ником»:
/// сопоставление идёт по `user_id`, а ник из лобби показывается в пульте, чтобы
/// было видно, кого именно не удалось сопоставить.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LobbyUser {
    pub user_id: i64,
    pub username: Option<String>,
    pub avatar_url: Option<String>,
    pub country_code: Option<String>,
}

/// Что улетает на фронт после каждого опроса.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LobbyUpdate {
    /// Наш матч, а не лобби.
    pub match_id: i64,
    pub room_id: i64,
    /// Карта, которая играется прямо сейчас.
    pub current_game_id: Option<i64>,
    /// Порядок снимков общий для всех запусков опроса, в том числе после паузы.
    pub revision: u64,
    pub at: Option<String>,
    /// Последние карты, включая результаты, пришедшие до открытия пульта.
    pub games: Vec<LobbyGame>,
    /// Кто в лобби. Приходит вместе с матчем и стоит бесплатно.
    pub users: Vec<LobbyUser>,
    /// Лобби не читается. Опрос при этом продолжается: связь могла мигнуть.
    pub error: Option<String>,
}

/// Опрос привязан к одному матчу и не зависит от запущенного эфира.
pub struct Running {
    pub match_id: i64,
    pub room_id: i64,
    pub(super) snapshot: LobbyUpdate,
    pub(super) task: tokio::task::JoinHandle<()>,
}

fn revision() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl LobbyUpdate {
    pub(super) fn pending(match_id: i64, room_id: i64) -> Self {
        Self {
            match_id,
            room_id,
            revision: revision(),
            current_game_id: None,
            at: None,
            games: vec![],
            users: vec![],
            error: None,
        }
    }

    fn update(&mut self, result: Result<(&MatchDto, Vec<LobbyGame>), String>) {
        self.revision = revision();
        self.at = Some(crate::db::now_iso());
        match result {
            Err(error) => self.error = Some(error),
            Ok((dto, games)) => {
                self.error = None;
                self.current_game_id = dto.current_game_id;
                self.users = dto.users.iter().map(to_user).collect();
                for game in games {
                    self.games.retain(|old| old.game_id != game.game_id);
                    self.games.push(game);
                }
                self.games.sort_unstable_by_key(|game| game.game_id);
                // Счёт на экране относится к последним картам. Вся история — в SQLite.
                self.games.drain(..self.games.len().saturating_sub(32));
            }
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Running {
    pub fn is_alive(&self) -> bool {
        !self.task.is_finished()
    }
}

/// Курсор по событиям лобби.
///
/// Два числа вместо одного — ровно из-за ловушки: `high_water` растёт вместе с
/// `latest_event_id`, а `pending` держит событие игры, результатов которой ещё нет.
#[derive(Debug, Default, Clone, Copy)]
struct Cursor {
    high_water: Option<i64>,
    pending: Option<i64>,
}

impl Cursor {
    /// С каким `after` идти в следующий запрос.
    ///
    /// Пока есть незакрытая игра, курсор стоит **на единицу позади** её события:
    /// только так оно вернётся снова — уже со скорами.
    fn request(&self) -> Option<i64> {
        match self.pending {
            Some(event) => Some(event - 1),
            None => self.high_water,
        }
    }

    /// Учитывает ответ: двигает границу и запоминает незакрытую игру.
    fn absorb(&mut self, dto: &MatchDto, games: &[(i64, bool)]) {
        // Ответ приходит страницей: `latest_event_id` — это конец всей истории
        // лобби, а не конец того, что нам отдали. Взять его за frontier значит
        // перепрыгнуть события между последним увиденным и хвостом, и игры из
        // этого промежутка не попадут в статистику никогда. Поэтому двигаемся
        // по последнему реально увиденному событию, а на пустой странице —
        // сразу к latest: пропускать там нечего.
        let seen = dto.events.iter().map(|e| e.id).max();
        if let Some(last) = seen {
            self.high_water = Some(match self.high_water {
                Some(had) => had.max(last),
                None => last,
            });
        } else if let Some(latest) = dto.latest_event_id {
            self.high_water = Some(match self.high_water {
                Some(had) => had.max(latest),
                None => latest,
            });
        }

        // Незакрытой считаем игру, у которой нет конца или пусты скоры. Именно
        // «нет результата», а не «идёт по мнению API»: короткий промежуток между
        // концом карты и появлением скоров тоже нельзя проезжать курсором.
        let still_waiting = self.pending.filter(|id| !games.iter().any(|(seen, _)| seen == id));
        self.pending = games
            .iter()
            .filter(|(_, complete)| !complete)
            .map(|(event, _)| *event)
            .chain(still_waiting)
            .min();
    }
}

/// Каждый запрос выполняется без блокировок. Только сохранение и публикация
/// синхронизируются со сменой привязки и остановкой турнира.
pub fn start(app: &AppHandle, state: Arc<AppState>, match_id: i64, room_id: i64) -> Running {
    let app = app.clone();
    let client = Arc::clone(&state);
    start_with(
        state,
        match_id,
        room_id,
        move |after| {
            let client = Arc::clone(&client);
            async move {
                let creds = client.credentials()?;
                client.limiter.acquire().await;
                client.osu.match_state(&creds, room_id, after).await
            }
        },
        move |update| emit(&app, update),
    )
}

fn start_with<F, Fut>(
    state: Arc<AppState>,
    match_id: i64,
    room_id: i64,
    mut fetch: F,
    publish: impl Fn(LobbyUpdate) + Send + 'static,
) -> Running
where
    F: FnMut(Option<i64>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = crate::error::Result<MatchDto>> + Send,
{
    let snapshot = LobbyUpdate::pending(match_id, room_id);
    let task = tokio::spawn(async move {
        let mut cursor = Cursor::default();
        let mut failures = 0u32;
        loop {
            let reply = fetch(cursor.request()).await;
            let pause = {
                let mut guard = state.lobby.0.lock().await;
                let Some(running) = guard.get_mut(&match_id) else { break };
                // После снятия и возврата той же комнаты одного её номера мало.
                if running.task.id() != tokio::task::id() {
                    break;
                }
                let applied = apply_reply(&state.db, &mut running.snapshot, &mut cursor, reply);
                match applied {
                    Ok(false) => break,
                    Ok(true) => failures = 0,
                    Err(error) => {
                        failures = if matches!(error, crate::error::AppError::NoCredentials) {
                            ERROR_STREAK
                        } else {
                            failures.saturating_add(1)
                        };
                        running.snapshot.update(Err(error.to_string()));
                    }
                }
                publish(running.snapshot.clone());
                if failures >= ERROR_STREAK { ERROR_EVERY } else { POLL_EVERY }
            };
            tokio::time::sleep(pause).await;
        }
    });
    Running { match_id, room_id, snapshot, task }
}

/// Ошибки сети и записи не двигают курсор. Поздние ответы, включая ошибки,
/// отбрасываются, если матч завершён, приостановлен или сменил лобби.
fn apply_reply(
    db: &crate::db::Db,
    snapshot: &mut LobbyUpdate,
    cursor: &mut Cursor,
    reply: crate::error::Result<MatchDto>,
) -> crate::error::Result<bool> {
    let data = db.with_tx(|conn| {
        if crate::db::air::binding(conn, snapshot.match_id)? != Some(snapshot.room_id) {
            return Ok(None);
        }
        let dto = reply?;
        if dto.info.as_ref().is_some_and(|m| m.id != snapshot.room_id) {
            return Err(crate::error::AppError::Other("osu! вернул другое лобби".into()));
        }
        let (games, flags) = collect(&dto);
        for game in games.iter().filter(|g| g.end_time.is_some() && !g.scores.is_empty()) {
            crate::db::air::save_lobby_game(conn, snapshot.match_id, &to_save(game))?;
        }
        Ok(Some((dto, games, flags)))
    })?;
    let Some((dto, games, flags)) = data else { return Ok(false) };
    cursor.absorb(&dto, &flags);
    snapshot.update(Ok((&dto, games)));
    Ok(true)
}

fn to_user(dto: &crate::osu::dto::MatchUserDto) -> LobbyUser {
    LobbyUser {
        user_id: dto.id,
        username: dto.username.clone(),
        avatar_url: dto.avatar_url.clone(),
        country_code: dto.country_code.clone(),
    }
}

fn to_save(game: &LobbyGame) -> LobbyGameSave {
    LobbyGameSave {
        game_id: game.game_id,
        beatmap_id: game.beatmap_id,
        beatmapset_id: game.beatmapset_id,
        title: game.title.clone(),
        start_time: game.start_time.clone(),
        end_time: game.end_time.clone(),
        mods: game.mods.clone(),
        total_length: game.total_length,
        scores: game
            .scores
            .iter()
            .map(|s| LobbyScoreSave {
                osu_user_id: s.user_id,
                total_score: s.total_score,
                accuracy: s.accuracy,
                max_combo: s.max_combo,
                passed: s.passed,
                rank: s.rank.clone(),
                mods: s.mods.clone(),
                great: s.great,
                ok: s.ok,
                meh: s.meh,
                miss: s.miss,
            })
            .collect(),
    }
}

fn emit(app: &AppHandle, update: LobbyUpdate) {
    let _ = app.emit("air:lobby", update);
}

/// Разбирает ответ: карты для эфира и пометки «результат собран» для курсора.
fn collect(dto: &MatchDto) -> (Vec<LobbyGame>, Vec<(i64, bool)>) {
    let mut games = Vec::new();
    let mut flags = Vec::new();

    for event in &dto.events {
        let Some(game) = &event.game else { continue };
        let complete = game.end_time.is_some() && !game.scores.is_empty();
        flags.push((event.id, complete));
        games.push(to_game(game));
    }

    (games, flags)
}

fn to_game(game: &MatchGameDto) -> LobbyGame {
    let map = game.beatmap.as_ref();
    LobbyGame {
        game_id: game.id,
        beatmap_id: game.beatmap_id.or_else(|| map.map(|m| m.id)),
        beatmapset_id: map.and_then(|m| m.beatmapset_id),
        title: map.map(|m| {
            let set = m.beatmapset.as_ref();
            let artist = set.map(|s| s.artist.as_str()).unwrap_or("");
            let title = set.map(|s| s.title.as_str()).unwrap_or("");
            format!("{artist} — {title} [{}]", m.version).trim().to_string()
        }),
        start_time: game.start_time.clone(),
        end_time: game.end_time.clone(),
        mods: game.mods.clone(),
        total_length: map.and_then(|m| m.total_length),
        scores: game
            .scores
            .iter()
            .map(|s| LobbyScore {
                user_id: s.user_id,
                total_score: s.total_score.unwrap_or(0),
                accuracy: s.accuracy,
                max_combo: s.max_combo,
                passed: s.passed.or_else(|| s.details.as_ref()?.pass).unwrap_or(false),
                rank: s.rank.clone(),
                mods: s.mods.clone(),
                great: s.statistics.as_ref().and_then(|x| x.great),
                ok: s.statistics.as_ref().and_then(|x| x.ok),
                meh: s.statistics.as_ref().and_then(|x| x.meh),
                miss: s.statistics.as_ref().and_then(|x| x.miss),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dto(json: &str) -> MatchDto {
        serde_json::from_str(json).expect("тестовый json валиден")
    }

    #[test]
    fn mods_and_scores_from_both_api_formats() {
        let response = dto(r#"{"events":[{"id":123,"game":{
            "id":71,"mods":[{"acronym":"DT","settings":{"speed_change":1.5}},"HD"],
            "scores":[{"user_id":10,"score":123,"match":{"pass":true},
                       "mods":[{"acronym":"HR"}],"statistics":{"count_300":12}},
                      {"user_id":11,"passed":false,"total_score":234,"mods":["HD"]}]
        }}]}"#);
        let (games, _) = collect(&response);
        assert_eq!(games[0].mods, ["DT", "HD"]);
        let scores = &games[0].scores;
        assert_eq!(scores[0].great, Some(12));
        assert_eq!(scores[0].mods, ["HR"]);
        assert!(scores[0].passed && !scores[1].passed);
    }

    #[test]
    fn temporary_empty_page_does_not_abandon_the_running_game() {
        let mut cursor = Cursor::default();
        cursor.absorb(&dto(r#"{"events":[{"id":42}]}"#), &[(42, false)]);
        cursor.absorb(&dto(r#"{"events":[],"latest_event_id":51}"#), &[]);
        assert_eq!(cursor.request(), Some(41));
        cursor.absorb(&dto(r#"{"events":[{"id":42}]}"#), &[(42, true)]);
        assert_eq!(cursor.request(), Some(51));
    }

    fn test_state() -> (Arc<AppState>, i64, Vec<i64>) {
        use crate::db::{air, players, tournaments};
        let path = std::env::temp_dir().join(format!("osucup-lobbies-{}", uuid::Uuid::new_v4()));
        let state = Arc::new(AppState::new(path).unwrap());
        let (tid, ids) = state.db.with_tx(|c| {
            let tid = tournaments::create(c, "Лобби", 2, 1)?;
            for name in ["A", "B", "C", "D"] {
                let player = players::create(c, name, None, None)?;
                tournaments::add_player(c, tid, player, false)?;
            }
            tournaments::start(c, tid)?;
            tournaments::confirm(c, tid)?;
            let ids = tournaments::bracket_of(c, tid)?.matches.into_iter()
                .filter(|m| m.player_a.is_some() && m.player_b.is_some())
                .map(|m| m.id).collect::<Vec<_>>();
            assert_eq!(ids.len(), 2);
            air::set_lobby(c, ids[0], Some(101))?;
            air::set_lobby(c, ids[1], Some(102))?;
            Ok((tid, ids))
        }).unwrap();
        (state, tid, ids)
    }

    fn cleanup(state: Arc<AppState>) {
        let path = state.data_dir.clone();
        drop(state);
        assert_eq!(path.parent(), Some(std::env::temp_dir().as_path()));
        assert!(path.file_name().unwrap().to_string_lossy().starts_with("osucup-lobbies-"));
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn parallel_polls_retry_without_replaying_actions_or_scores() {
        let (state, _, ids) = test_state();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        for (index, &id) in ids.iter().enumerate() {
            let room = 101 + index as i64;
            let tx = tx.clone();
            let mut call = 0;
            let mut guard = state.lobby.0.lock().await;
            let job = start_with(Arc::clone(&state), id, room, move |after| {
                call += 1;
                let n = call;
                async move {
                    if n == 1 {
                        assert!(after.is_none());
                        return Ok(dto(r#"{"current_game_id":7,"events":[{"id":10,"game":{"id":7}}]}"#));
                    }
                    if n == 2 && room == 101 {
                        assert_eq!(after, Some(9));
                        return Err(crate::error::AppError::Offline);
                    }
                    assert_eq!(after, Some(if n == 2 || (n == 3 && room == 101) { 9 } else { 10 }));
                    Ok(serde_json::from_value(serde_json::json!({
                        "match": {"id": room},
                        "events": [{"id":10,"game":{"id":room*10,"end_time":"done",
                            "scores":[{"user_id":room,"total_score":1234}]}}]
                    })).unwrap())
                }
            }, move |snapshot| tx.send(snapshot).unwrap());
            guard.insert(id, job);
        }
        for pass in 1..=4 {
            let mut seen = Vec::new();
            for _ in 0..2 {
                let snapshot = tokio::time::timeout(Duration::from_secs(6), rx.recv())
                    .await.unwrap().unwrap();
                assert_eq!(snapshot.error.is_some(), pass == 2 && snapshot.room_id == 101);
                let current = state.lobby.snapshot(&state, snapshot.match_id).await.unwrap().unwrap();
                assert_eq!(current.revision, snapshot.revision);
                if pass >= 3 {
                    assert_eq!(snapshot.games.iter().filter(|g| g.end_time.is_some()).count(), 1);
                }
                seen.push(snapshot.room_id);
            }
            seen.sort_unstable();
            assert_eq!(seen, [101, 102]);
        }
        state.db.with(|c| {
            for (table, count) in [("lobby_games", 2), ("lobby_scores", 2), ("match_actions", 0)] {
                let n: i64 = c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
                assert_eq!(n, count, "{table}");
            }
            Ok(())
        }).unwrap();
        state.lobby.stop(None).await.unwrap();
        tokio::task::yield_now().await;
        cleanup(state);
    }

    #[test]
    fn late_lobby_replies_are_discarded_on_pause_rebind_and_reset() {
        use crate::db::{air, matches, tournaments};
        let (state, tid, ids) = test_state();
        let id = ids[0];
        let mut cursor = Cursor::default();
        let mut snapshot = LobbyUpdate::pending(id, 101);
        let revision = snapshot.revision;
        let reply = || Ok(dto(r#"{"events":[{"id":10,"game":{"id":90,"end_time":"x",
            "scores":[{"user_id":5,"score":123}]}}]}"#));
        state.db.with_tx(|c| Ok(tournaments::stop(c, tid)?)).unwrap();
        assert!(!apply_reply(&state.db, &mut snapshot, &mut cursor, reply()).unwrap());
        state.db.with_tx(|c| {
            tournaments::resume(c, tid)?;
            air::set_lobby(c, id, Some(103))?;
            Ok(())
        }).unwrap();
        assert!(!apply_reply(&state.db, &mut snapshot, &mut cursor, reply()).unwrap());
        state.db.with_tx(|c| {
            air::set_lobby(c, id, Some(101))?;
            matches::reset(c, id, true)?;
            Ok(())
        }).unwrap();
        assert!(!apply_reply(&state.db, &mut snapshot, &mut cursor, reply()).unwrap());
        assert_eq!(cursor.request(), None);
        assert_eq!(snapshot.revision, revision);
        state.db.with(|c| {
            assert!(!c.prepare("SELECT 1 FROM lobby_games")?.exists([])?);
            Ok(())
        }).unwrap();
        cleanup(state);
    }

    /// Ничего не происходит — курсор стоит на границе событий.
    #[test]
    fn lobby_page_must_not_skip_missing_events() {
        let mut cursor = Cursor::default();
        let page = dto(r#"{"events":[{"id":51},{"id":52}],"latest_event_id":104}"#);
        cursor.absorb(&page, &[]);
        assert_eq!(cursor.request(), Some(52));
    }

    #[test]
    fn idle_cursor_sits_on_latest() {
        let mut cursor = Cursor::default();
        let response = dto(r#"{"events": [], "latest_event_id": 40}"#);
        let (_, flags) = collect(&response);
        cursor.absorb(&response, &flags);
        assert_eq!(cursor.request(), Some(40));
    }

    /// Главная проверка: пока карта идёт, курсор стоит **позади** её события,
    /// иначе результат этой карты не вернётся никогда.
    #[test]
    fn running_game_holds_cursor_behind_its_event() {
        let mut cursor = Cursor::default();
        let response = dto(
            r#"{"latest_event_id": 51, "current_game_id": 900,
                "events": [{"id": 51, "game": {"id": 900, "beatmap_id": 7,
                            "start_time": "2026-08-16T03:51:44Z", "end_time": null,
                            "mods": ["HD"], "scores": []}}]}"#,
        );
        let (games, flags) = collect(&response);
        cursor.absorb(&response, &flags);

        assert_eq!(flags, vec![(51, false)]);
        assert_eq!(cursor.request(), Some(50), "курсор обязан отставать на единицу");
        assert_eq!(games.len(), 1);
        assert!(games[0].scores.is_empty(), "живого счёта во время карты нет");
        assert!(games[0].end_time.is_none());
    }

    /// Скоры дописались в то же событие — вот теперь курсор можно двигать.
    #[test]
    fn finished_game_releases_cursor() {
        let mut cursor = Cursor::default();
        let running = dto(
            r#"{"latest_event_id": 51, "current_game_id": 900,
                "events": [{"id": 51, "game": {"id": 900, "end_time": null, "scores": []}}]}"#,
        );
        let (_, flags) = collect(&running);
        cursor.absorb(&running, &flags);
        assert_eq!(cursor.request(), Some(50));

        let done = dto(
            r#"{"latest_event_id": 51, "current_game_id": null,
                "events": [{"id": 51, "game": {"id": 900, "beatmap_id": 7,
                            "end_time": "2026-08-16T03:53:30Z", "mods": [],
                            "scores": [{"user_id": 11, "total_score": 512340,
                                        "accuracy": 0.982, "max_combo": 740,
                                        "passed": true, "rank": "S", "mods": [],
                                        "statistics": {"great": 700, "ok": 12, "miss": 1}}]}}]}"#,
        );
        let (games, flags) = collect(&done);
        cursor.absorb(&done, &flags);

        assert_eq!(cursor.request(), Some(51), "результат собран — курсор свободен");
        let score = &games[0].scores[0];
        assert_eq!(score.total_score, 512_340);
        assert_eq!(score.max_combo, Some(740));
        assert_eq!(score.great, Some(700));
        assert!(score.passed);
    }

    /// Старое имя поля тоже читается: `score` вместо `total_score`.
    #[test]
    fn legacy_score_field_is_read() {
        let response = dto(
            r#"{"events": [{"id": 1, "game": {"id": 2, "end_time": "x",
                 "scores": [{"user_id": 5, "score": 4242, "passed": false}]}}]}"#,
        );
        let (games, _) = collect(&response);
        assert_eq!(games[0].scores[0].total_score, 4242);
        assert!(!games[0].scores[0].passed);
    }

    /// Двух незакрытых игр быть не должно, но если API прислал — держимся
    /// самой ранней: потерять результат хуже, чем перечитать лишнее.
    #[test]
    fn two_open_games_hold_earliest() {
        let mut cursor = Cursor::default();
        let response = dto(
            r#"{"latest_event_id": 60,
                "events": [{"id": 55, "game": {"id": 1, "end_time": null, "scores": []}},
                           {"id": 60, "game": {"id": 2, "end_time": null, "scores": []}}]}"#,
        );
        let (_, flags) = collect(&response);
        cursor.absorb(&response, &flags);
        assert_eq!(cursor.request(), Some(54));
    }
}
