//! Что эфир хранит в базе.
//!
//! Хранится ровно то, что должно пережить перезапуск: настройки эфира этого
//! турнира, счётчик показов сцен и номер лобби у матча. Само состояние кадра
//! здесь не лежит — оно живёт в памяти, потому что после перезапуска эфира
//! показывать вчерашний кадр незачем.

use anyhow::Result;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use super::now_iso;

/// Сколько раз сцена выходила в эфир в этом турнире.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneShow {
    pub scene_id: String,
    /// Для сцен «по объекту» — игрок или пара. Пусто у обычных.
    pub object_key: String,
    pub shows: i64,
    pub last_at: Option<String>,
}

/// Настройки эфира турнира. Пустая строка — настроек ещё нет.
pub fn config(conn: &Connection, tournament_id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT json FROM air_config WHERE tournament_id = ?1",
            params![tournament_id],
            |r| r.get::<_, String>(0),
        )
        .ok())
}

pub fn set_config(conn: &Connection, tournament_id: i64, json: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO air_config (tournament_id, json, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(tournament_id) DO UPDATE SET json = ?2, updated_at = ?3",
        params![tournament_id, json, now_iso()],
    )?;
    Ok(())
}

pub fn shows(conn: &Connection, tournament_id: i64) -> Result<Vec<SceneShow>> {
    let mut st = conn.prepare(
        "SELECT scene_id, object_key, shows, last_at
           FROM air_shows WHERE tournament_id = ?1
          ORDER BY scene_id, object_key",
    )?;
    let rows = st.query_map(params![tournament_id], |r| {
        Ok(SceneShow {
            scene_id: r.get(0)?,
            object_key: r.get(1)?,
            shows: r.get(2)?,
            last_at: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Отмечает показ. Время нужно правилу «дольше всех не показывалась»,
/// счётчик — правилу неповторяемости.
pub fn note_show(
    conn: &Connection,
    tournament_id: i64,
    scene_id: &str,
    object_key: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO air_shows (tournament_id, scene_id, object_key, shows, last_at)
         VALUES (?1, ?2, ?3, 1, ?4)
         ON CONFLICT(tournament_id, scene_id, object_key)
           DO UPDATE SET shows = shows + 1, last_at = ?4",
        params![tournament_id, scene_id, object_key, now_iso()],
    )?;
    Ok(())
}

/// Сбрасывает историю показов: турнир решили провести заново с теми же сценами.
pub fn clear_shows(conn: &Connection, tournament_id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM air_shows WHERE tournament_id = ?1",
        params![tournament_id],
    )?;
    Ok(())
}

/// Номер лобби матча. `None` — матч ведётся только судьёй.
pub fn set_lobby(conn: &Connection, match_id: i64, room_id: Option<i64>) -> Result<()> {
    if let Some(id) = room_id {
        anyhow::ensure!(id > 0, "номер лобби — это число из адреса матча osu!");
        // game_id уникален во всей базе. Два опроса одного лобби в разных
        // матчах присвоили бы каждую игру тому, кто получил ответ первым.
        let busy: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM matches m JOIN tournaments t ON t.id = m.tournament_id
                WHERE m.lobby_id = ?1 AND m.id <> ?2 AND m.status <> 'finished'
                  AND t.status IN ('running', 'stopped') AND t.imported = 0)",
            params![id, match_id],
            |r| r.get(0),
        )?;
        anyhow::ensure!(!busy, "Это лобби уже привязано к другому матчу");
    }
    let changed = conn.execute(
        "UPDATE matches SET lobby_id = ?2 WHERE id = ?1 AND status <> 'finished'
           AND (?2 IS NULL OR player_a <> player_b)
           AND tournament_id IN (SELECT id FROM tournaments WHERE status = 'running' AND imported = 0)",
        params![match_id, room_id],
    )?;
    anyhow::ensure!(changed == 1, "Лобби доступно только для открытого матча запущенного турнира");
    Ok(())
}

// ────────────────────────────────────────── статистика из лобби
//
// Завершённые игры привязанного лобби складываются сюда для турнирного
// профиля. Судья и журнал действий остаются единственным источником
// результатов матча — эти таблицы на сетку и счёт не влияют никак.

/// Игра лобби в виде для записи. Отдельная структура, а не DTO поллера:
/// слой базы не должен знать про osu!-типы, а поллер — про колонки.
#[derive(Debug, Clone)]
pub struct LobbyGameSave {
    pub game_id: i64,
    pub beatmap_id: Option<i64>,
    pub beatmapset_id: Option<i64>,
    pub title: Option<String>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    pub mods: Vec<String>,
    pub total_length: Option<i64>,
    pub scores: Vec<LobbyScoreSave>,
}

#[derive(Debug, Clone)]
pub struct LobbyScoreSave {
    pub osu_user_id: Option<i64>,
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

/// Привязка матча к лобби и его состояние — то, по чему опрос решает,
/// продолжать ли работу. Живёт здесь, а не в поллере: поллер не должен
/// знать ни про экраны, ни про то, кто его запустил.
const ACTIVE: &str = "SELECT m.id, m.lobby_id FROM matches m
    JOIN tournaments t ON t.id = m.tournament_id
    WHERE m.lobby_id IS NOT NULL AND m.status <> 'finished'
      AND t.status = 'running' AND t.imported = 0";

pub fn binding(conn: &Connection, match_id: i64) -> Result<Option<i64>> {
    use rusqlite::OptionalExtension;
    Ok(conn.query_row(&format!("{ACTIVE} AND m.id = ?1"), [match_id], |r| r.get(1)).optional()?)
}

/// Матчи, которые прямо сейчас идут с привязанным лобби. Нужны на старте
/// приложения: статистика турнира не должна зависеть от того, открыт ли экран
/// матча и не забыл ли организатор нажать «привязать» ещё раз.
pub fn active_lobbies(conn: &Connection) -> Result<Vec<(i64, i64)>> {
    let mut st = conn.prepare(ACTIVE)?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Сохранить завершённую игру. Повторный вызов с тем же `game_id` —
/// ничего не меняет: поллер перечитывает одно и то же событие лобби
/// несколько раз, записать скоры дважды он не имеет права.
pub fn save_lobby_game(
    conn: &Connection,
    match_id: i64,
    game: &LobbyGameSave,
) -> anyhow::Result<()> {
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO lobby_games
             (match_id, game_id, beatmap_id, beatmapset_id, title,
              start_time, end_time, mods, total_length, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            match_id,
            game.game_id,
            game.beatmap_id,
            game.beatmapset_id,
            game.title,
            game.start_time,
            game.end_time,
            serde_json::to_string(&game.mods)?,
            game.total_length,
            now_iso(),
        ],
    )?;
    // При переподключении могут прийти недостающие результаты. Игры,
    // записанные за другим матчем, остаются только у него.
    let row_id = if inserted == 1 {
        conn.last_insert_rowid()
    } else {
        use rusqlite::OptionalExtension;
        let existing: Option<i64> = conn.query_row(
            "SELECT id FROM lobby_games WHERE game_id = ?1 AND match_id = ?2",
            params![game.game_id, match_id],
            |r| r.get(0),
        ).optional()?;
        let Some(id) = existing else { return Ok(()) };
        id
    };

    let mut st = conn.prepare(
        "INSERT OR IGNORE INTO lobby_scores
             (game_id, osu_user_id, total_score, accuracy, max_combo, passed,
              score_rank, mods, great, ok, meh, miss)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    )?;
    for s in &game.scores {
        // NULL не участвует в UNIQUE(game_id, osu_user_id). Анонимные
        // результаты без связи с игроком не добавляем повторно.
        if inserted == 0 && s.osu_user_id.is_none() {
            continue;
        }
        st.execute(params![
            row_id,
            s.osu_user_id,
            s.total_score,
            s.accuracy,
            s.max_combo,
            s.passed,
            s.rank,
            serde_json::to_string(&s.mods)?,
            s.great,
            s.ok,
            s.meh,
            s.miss,
        ])?;
    }
    Ok(())
}

// ────────────────────────────────────────────────── профили osu!

/// Профиль игрока для сцен с цифрами.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OsuProfile {
    pub osu_user_id: i64,
    pub username: Option<String>,
    pub pp: Option<f64>,
    pub global_rank: Option<i64>,
    pub country_rank: Option<i64>,
    pub country_code: Option<String>,
    /// Проценты, как их показывает профиль.
    pub accuracy: Option<f64>,
    pub play_count: Option<i64>,
}

/// Свежий профиль из кеша. Сутки — потому что за эфир ранг не меняется,
/// а бюджет запросов один на всё приложение.
pub fn cached_profile(conn: &Connection, osu_user_id: i64) -> Option<OsuProfile> {
    let json: String = conn
        .query_row(
            "SELECT json FROM osu_profiles
              WHERE osu_user_id = ?1
                AND julianday('now') - julianday(fetched_at) < 1.0",
            params![osu_user_id],
            |r| r.get(0),
        )
        .ok()?;
    serde_json::from_str(&json).ok()
}

pub fn save_profile(conn: &Connection, profile: &OsuProfile) -> Result<()> {
    conn.execute(
        "INSERT INTO osu_profiles (osu_user_id, json, fetched_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(osu_user_id) DO UPDATE SET json = ?2, fetched_at = ?3",
        params![
            profile.osu_user_id,
            serde_json::to_string(profile)?,
            now_iso()
        ],
    )?;
    Ok(())
}
