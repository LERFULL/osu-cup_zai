//! Единые ограничения для судейства и правок турнирной сетки.
use anyhow::{ensure, Result};
use rusqlite::Connection;

use super::tournaments::{ensure_local, status_of};
use crate::model::{ByRound, Match};

pub fn playing(conn: &Connection, id: i64) -> Result<()> {
    ensure!(status_of(conn, id)? == "running", "Играть можно только в запущенном турнире");
    Ok(())
}

pub fn editable(conn: &Connection, id: i64) -> Result<()> {
    ensure!(status_of(conn, id)? != "finished", "Сначала отмени итоговый расчёт турнира");
    Ok(())
}

pub fn correction(conn: &Connection, m: &Match, emergency: bool) -> Result<()> {
    ensure_local(conn, m.tournament_id)?;
    let status = status_of(conn, m.tournament_id)?;
    ensure!(matches!(status.as_str(), "running" | "stopped" | "finished"),
            "Сначала запусти турнир");
    ensure!(emergency, "Для исправления результата включи аварийную правку");
    Ok(())
}

pub fn opponents(m: &Match) -> Result<(i64, i64)> {
    match (m.player_a, m.player_b) {
        (Some(a), Some(b)) if a != b => Ok((a, b)),
        _ => anyhow::bail!("Матч требует двух разных участников"),
    }
}

pub fn rules(target: &ByRound, bans: &ByRound, advantage: i64, first: &str) -> Result<()> {
    ensure!(std::iter::once(&target.default).chain(target.rounds.values())
            .all(|x| (1..=16).contains(x)), "До скольких побед — от одной до шестнадцати");
    ensure!(std::iter::once(&bans.default).chain(bans.rounds.values())
            .all(|x| (0..=8).contains(x)), "Банов на игрока — от нуля до восьми");
    ensure!(matches!(first, "random" | "higherSeed" | "lowerSeed"), "Неизвестное правило первого бана");
    ensure!((0..=3).contains(&advantage) && advantage < target.at_key("grand", 1),
        "Преимущество верхней сетки должно быть меньше цели гранд-финала");
    Ok(())
}

/// В незавершённой части сетки у игрока ровно одно место, пока он не выбыл.
pub fn bracket(conn: &Connection, id: i64) -> Result<()> {
    let conflict: bool = conn.query_row(
        "WITH seats AS (
            SELECT player_a AS player FROM matches WHERE tournament_id = ?1 AND status <> 'finished'
            UNION ALL
            SELECT player_b FROM matches WHERE tournament_id = ?1 AND status <> 'finished'
         )
         SELECT EXISTS(
            SELECT player FROM seats WHERE player IS NOT NULL GROUP BY player
            HAVING COUNT(*) > 1 OR player NOT IN (
                SELECT player_id FROM tournament_players WHERE tournament_id = ?1
            )
         ) OR EXISTS(
            SELECT 1 FROM matches WHERE tournament_id = ?1 AND
               (player_a = player_b OR (winner_id IS NOT NULL AND
                winner_id IS NOT player_a AND winner_id IS NOT player_b))
         )",
        [id], |r| r.get(0),
    )?;
    ensure!(!conflict, "Сетка противоречит составу или участник занимает два места");
    Ok(())
}

pub fn startable(conn: &Connection, id: i64) -> Result<()> {
    let t = super::tournaments::get(conn, id)?;
    rules(&t.target_score, &t.bans_per_round, t.grand_advantage, &t.first_ban)?;
    ensure!(t.players.len() >= 2 && t.players.len() as i64 == t.bracket_size &&
        t.players.iter().enumerate().all(|(i,p)| p.seed == Some(i as i64 + 1)),
        "Проверь состав и сеяние, затем пересобери сетку");
    bracket(conn, id)?;
    let (seated, started, matches): (i64, i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM((player_a IS NOT NULL) + (player_b IS NOT NULL)), 0),
                COALESCE(SUM(status <> 'pending' OR first_ban_by IS NOT NULL OR
                    EXISTS(SELECT 1 FROM match_actions a WHERE a.match_id = m.id)), 0), COUNT(*)
         FROM matches m WHERE tournament_id = ?1", [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    )?;
    let expected = if t.bracket_size == 2 { 1 } else { 2 * t.bracket_size - 2 };
    ensure!(started == 0 && seated == t.bracket_size && matches == expected,
        "Состав или результаты изменились до старта. Пересобери сетку");
    Ok(())
}
