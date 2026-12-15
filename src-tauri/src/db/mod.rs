//! Слой SQLite. Одно соединение под мьютексом — приложение однопользовательское,
//! конкуренции за запись нет, а WAL и busy_timeout закрывают редкие пересечения.

pub mod air;
pub mod beatmaps;
pub mod bracket;
pub mod collections;
pub mod downloads;
pub mod exclusions;
pub mod feasible;
pub mod generate;
pub mod history;
pub mod labels;
mod lifecycle;
pub mod matches;
pub mod players;
pub mod pools;
pub mod prize;
pub mod series;
pub mod sources;
pub mod supply;
pub mod templates;
pub mod tournaments;

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, Transaction};

use crate::error::{AppError, Result};

/// Полная схема первой версии. Все выражения идемпотентны (IF NOT EXISTS),
/// поэтому повторное применение безопасно.
const SCHEMA_V1: &str = include_str!("schema.sql");

/// Шаблоны из коробки. Отдельной версией, а не частью схемы: у того, кто уже
/// запускал приложение, схема применена, а шаблонов ещё нет.
const BUILTIN_TEMPLATES: &str = include_str!("migrations/002_builtin_templates.sql");

/// Серии, источники и исключения. Здесь есть ALTER TABLE, поэтому, в отличие
/// от схемы, выражение не идемпотентно: применяется ровно один раз по версии.
const SERIES: &str = include_str!("migrations/003_series_sources_exclusions.sql");

/// Редактор турниров: привязка маппулов к раундам, преимущество сетки,
/// замороженное правило матча и журнал правок.
const EDITOR: &str = include_str!("migrations/004_tournament_editor.sql");

/// Эфир: настройки, счётчик показов сцен и ссылка на лобби матча.
const AIR: &str = include_str!("migrations/005_air.sql");

/// Призовой фонд: конфиг в турнире, флаг новичка и значения приложения.
const PRIZE: &str = include_str!("migrations/006_prize.sql");

/// Загрузки: очередь пачек, память модов удалённых карт, кеш профилей osu!.
const DOWNLOADS: &str = include_str!("migrations/007_downloads.sql");

/// Библиотека 2.0: вложенные папки коллекций. Список карт всегда агрегируется
/// по наборам — переключателя больше нет, миграция для этого не нужна.
const LIBRARY: &str = include_str!("migrations/008_library_folders.sql");

/// Серия ↔ турнир: жёсткая привязка одной серии к одному турниру.
const SERIES_TOURNAMENT: &str = include_str!("migrations/009_series_tournament.sql");

/// Турнирная статистика из лобби: завершённые игры и скоры игроков.
const LOBBY_STATS: &str = include_str!("migrations/010_lobby_stats.sql");

/// Миграции по возрастанию версии. Чтобы добавить версию 6, допиши пару
/// `(6, include_str!("migrations/006_...sql"))` — цикл применит её сам.
const MIGRATIONS: &[(i64, &str)] = &[
    (1, SCHEMA_V1),
    (2, BUILTIN_TEMPLATES),
    (3, SERIES),
    (4, EDITOR),
    (5, AIR),
    (6, PRIZE),
    (7, DOWNLOADS),
    (8, LIBRARY),
    (9, SERIES_TOURNAMENT),
    (10, LOBBY_STATS),
    (11, include_str!("migrations/011_history_and_settlements.sql")),
];

/// Версия схемы, которую ожидает текущий код.
const TARGET_VERSION: i64 = MIGRATIONS[MIGRATIONS.len() - 1].0;

fn schema_version(conn: &Connection) -> Result<i64> {
    let version = conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?;
    if !(0..=TARGET_VERSION).contains(&version) {
        return Err(AppError::Db(format!(
            "Несовместимая версия базы {version}. Приложение поддерживает версии до {TARGET_VERSION}"
        )));
    }
    Ok(version)
}

// В выпусках до v11 отдельные ALTER успевали сохраниться до смены user_version.
// Все ADD COLUMN в этих миграциях однострочные. Остальной SQL выполняем целиком
// (в том числе триггеры, в которых встречаются внутренние точки с запятой).
fn apply_migration(conn: &Connection, target: i64, sql: &str) -> Result<()> {
    if !(3..=10).contains(&target) {
        return Ok(conn.execute_batch(sql)?);
    }
    let mut pending = String::new();
    for line in sql.lines() {
        let words: Vec<_> = line.split_whitespace().collect();
        if let ["ALTER", "TABLE", table, "ADD", "COLUMN", column, ty, ..] = words.as_slice() {
            conn.execute_batch(&pending)?;
            pending.clear();
            let existing: Option<String> = conn.query_row(
                "SELECT type FROM pragma_table_info(?1) WHERE name = ?2",
                [table, column], |r| r.get(0),
            ).optional()?;
            if let Some(existing) = existing {
                if !existing.eq_ignore_ascii_case(ty.trim_end_matches(';')) {
                    return Err(AppError::Db(format!("Неожиданный тип колонки {table}.{column}")));
                }
                continue;
            }
        }
        pending.push_str(line);
        pending.push('\n');
    }
    Ok(conn.execute_batch(&pending)?)
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let version = schema_version(&tx)?;
    for &(target, sql) in MIGRATIONS {
        if target > version {
            apply_migration(&tx, target, sql)?;
            if target == 11 {
                freeze_legacy_maps(&tx)?;
            }
            tx.pragma_update(None, "user_version", target)?;
        }
    }
    tx.commit()?;
    Ok(())
}

// Старые партии хранили только ID карты. Сохраняем её в том же формате,
// что и при первом бане в новом матче, до следующей правки библиотеки.
fn freeze_legacy_maps(conn: &Connection) -> Result<()> {
    let ids = conn
        .prepare("SELECT DISTINCT beatmap_id FROM match_slots WHERE beatmap_json IS NULL AND beatmap_id IS NOT NULL")?
        .query_map([], |row| row.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut update = conn.prepare(
        "UPDATE match_slots SET beatmap_json = ?1 WHERE beatmap_id = ?2 AND beatmap_json IS NULL",
    )?;
    for id in ids {
        if let Some(map) = beatmaps::get(conn, id)? {
            update.execute(rusqlite::params![serde_json::to_string(&map)?, id])?;
        }
    }
    Ok(())
}

pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    /// Открывает (и при необходимости создаёт) базу, настраивает прагмы
    /// и доводит схему до целевой версии.
    pub fn open(path: impl AsRef<Path>) -> Result<Db> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }

        let mut conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_millis(5000))?;
        let version = schema_version(&conn)?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        if version < TARGET_VERSION {
            migrate(&mut conn)?;
        }
        Ok(Db { conn: Mutex::new(conn) })
    }

    /// Доступ к соединению для чтения и одиночных записей.
    pub fn with<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = self.lock()?;
        f(&conn)
    }

    /// Транзакция: закрывается коммитом, при ошибке замыкания — откатом.
    pub fn with_tx<T>(&self, f: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| AppError::Db("Соединение с базой повреждено после сбоя".into()))
    }
}

/// Одна операция может вызываться и из IPC-транзакции, и напрямую.
/// Ошибка на любом шаге отменяет всю операцию.
pub(super) fn atomic<T, E: From<rusqlite::Error>>(
    conn: &Connection, f: impl FnOnce() -> std::result::Result<T, E>,
) -> std::result::Result<T, E> {
    if !conn.is_autocommit() {
        return f();
    }
    let tx = conn.unchecked_transaction()?;
    let result = f()?;
    tx.commit()?;
    Ok(result)
}

/// Текущее время в RFC3339 (UTC) — единый формат для всех колонок с датами.
pub fn now_iso() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

// ──────────────────────────────────────────────────────── общие мелочи

/// Строка вида `?,?,?` под нужное число биндингов.
pub(crate) fn placeholders(n: usize) -> String {
    let mut s = String::with_capacity(n * 2);
    for i in 0..n {
        if i > 0 {
            s.push(',');
        }
        s.push('?');
    }
    s
}

/// Предел переменных в запросе SQLite — 999. Режем пачки с запасом.
pub(crate) const CHUNK: usize = 500;

#[cfg(test)]
mod tests;
