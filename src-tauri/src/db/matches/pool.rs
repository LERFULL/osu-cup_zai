//! Выбор пула при старте и неизменяемый состав карт конкретного матча.
use anyhow::Result;
use rusqlite::{params, Connection};
use crate::model::{round_key, Beatmap, Match, Tournament};

pub(super) fn choose(conn: &Connection, m: &Match, t: &Tournament) -> Result<Option<i64>> {
    let fixed: bool = conn.query_row("SELECT pool_override FROM matches WHERE id = ?1",
                                     [m.id], |r| r.get(0))?;
    if fixed || t.pool_ids.is_empty() || m.status != "pending" {
        return Ok(m.pool_id);
    }
    if let Some(bound) = t.pool_by_round.get(&round_key(&m.bracket, m.round)) {
        return Ok(Some(*bound));
    }
    let mut cycle: Vec<_> = t.pool_ids.iter().copied()
        .filter(|id| !t.pool_by_round.values().any(|x| x == id)).collect();
    if cycle.is_empty() {
        cycle = t.pool_ids.clone();
    }
    if !t.no_repeat_pool {
        let i: i64 = conn.query_row("SELECT ABS(random()) % ?1", [cycle.len() as i64], |r| r.get(0))?;
        return Ok(Some(cycle[i as usize]));
    }
    // Выбираем самый давно игравшийся пул. Пока есть неиспользованные,
    // ни один уже выданный не повторится, даже при старте матчей вразнобой.
    let mut st = conn.prepare(
        "SELECT pool_id, MAX(pool_order) FROM matches WHERE tournament_id = ?1
          AND pool_order IS NOT NULL AND pool_id IS NOT NULL AND is_walkover = 0
          GROUP BY pool_id",
    )?;
    let used = st.query_map([t.id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()?;
    Ok(cycle.into_iter().min_by_key(|id| used.get(id).copied().unwrap_or(0)))
}

pub(super) fn freeze(conn: &Connection, m: &Match) -> Result<()> {
    let Some(id) = m.pool_id else { return Ok(()) };
    if conn.prepare("SELECT 1 FROM match_slots WHERE match_id = ?1")?.exists([m.id])? {
        return Ok(());
    }
    let pool = crate::db::pools::get(conn, id)?;
    let mut insert = conn.prepare(
        "INSERT INTO match_slots(match_id, position, slot_label, mod, beatmap_id,
                                 beatmap_json, star_rating_with_mods)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for s in pool.slots {
        let map = s.beatmap.as_ref().map(serde_json::to_string).transpose()?;
        insert.execute(params![m.id, s.position, s.slot_label, s.mod_tag, s.beatmap_id,
                               map, s.star_rating_with_mods])?;
    }
    conn.execute("UPDATE pools SET is_locked = 1 WHERE id = ?1", [id])?;
    Ok(())
}

pub(super) struct Slot {
    pub slot_label: String,
    pub mod_tag: String,
    pub beatmap: Option<Beatmap>,
    pub star_rating_with_mods: Option<f64>,
}

pub(super) fn slots(conn: &Connection, m: &Match) -> Result<Vec<Slot>> {
    let mut st = conn.prepare(
        "SELECT slot_label, mod, beatmap_id, beatmap_json, star_rating_with_mods
         FROM match_slots WHERE match_id = ?1 ORDER BY position",
    )?;
    let mut rows = st.query([m.id])?;
    let mut slots = Vec::new();
    while let Some(row) = rows.next()? {
        let beatmap = match (row.get::<_, Option<String>>(3)?, row.get::<_, Option<i64>>(2)?) {
            (Some(raw), _) => Some(serde_json::from_str(&raw)?),
            (None, Some(id)) => crate::db::beatmaps::get(conn, id)?,
            _ => None,
        };
        slots.push(Slot {
            slot_label: row.get(0)?, mod_tag: row.get(1)?, beatmap,
            star_rating_with_mods: row.get(4)?,
        });
    }
    if slots.is_empty() {
        if let Some(id) = m.pool_id {
            slots.extend(crate::db::pools::get(conn, id)?.slots.into_iter().map(|s| Slot {
                slot_label: s.slot_label, mod_tag: s.mod_tag, beatmap: s.beatmap,
                star_rating_with_mods: s.star_rating_with_mods,
            }));
        }
    }
    Ok(slots)
}
