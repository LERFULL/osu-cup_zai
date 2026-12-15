//! Начисления по результатам турнира. Сохраняем только разницу с предыдущим
//! расчётом. Повторный вызов ничего не начисляет, отмена создаёт обратную запись.
use std::collections::BTreeMap;

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{AppError, Result};
use super::{kv_set_i64, state, tournaments};

pub(super) fn balance(conn: &Connection) -> Result<i64> {
    let value: Option<String> = conn.query_row(
        "SELECT value FROM app_kv WHERE key = 'jackpot'", [], |r| r.get(0),
    ).optional()?;
    match value {
        None => Ok(0),
        Some(raw) => raw.parse::<i64>().ok().filter(|v| *v >= 0)
            .ok_or_else(|| AppError::Db("Повреждён баланс джекпота".into())),
    }
}

pub(in crate::db) fn reconcile(conn: &Connection, id: i64) -> Result<()> {
    tournaments::ensure_local(conn, id)?;
    let t = tournaments::get(conn, id)?;
    let mut target = BTreeMap::new();
    if let Some(mut config) = t.prize {
        super::validate_numbers(&config)?;
        target.insert(("carry".to_owned(), None), -config.jackpot_in);
        let mut rolled = 0;
        if t.status == "finished" {
            let view = state(conn, id)?.ok_or_else(|| AppError::Db("Не удалось прочитать фонд".into()))?;
            if view.remainder < 0 {
                return Err(AppError::Other("Выплаты превышают призовой фонд".into()));
            }
            for row in view.rows {
                target.insert(("payout".to_owned(), Some(row.player_id)), row.total);
            }
            if config.addons.jackpot {
                rolled = view.remainder.max(0);
            }
        }
        target.insert(("roll".to_owned(), None), rolled);
        if config.rolled_out != rolled {
            config.rolled_out = rolled;
            conn.execute("UPDATE tournaments SET prize = ?2 WHERE id = ?1",
                         params![id, serde_json::to_string(&config)?])?;
        }
    }
    let mut st = conn.prepare(
        "SELECT kind, player_id, SUM(amount) FROM prize_ledger
          WHERE tournament_id = ?1 GROUP BY kind, player_id",
    )?;
    let mut rows = st.query([id])?;
    while let Some(row) = rows.next()? {
        let key = (row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?);
        let current = target.entry(key).or_default();
        *current = current.checked_sub(row.get::<_, i64>(2)?)
            .ok_or_else(|| AppError::Db("Неверная сумма в журнале выплат".into()))?;
    }
    let delta: i64 = target.iter().filter(|((kind, _), _)| kind != "payout")
        .try_fold(0_i64, |sum, (_, amount)| sum.checked_add(*amount))
        .ok_or_else(|| AppError::Db("Неверная сумма в журнале джекпота".into()))?;
    if delta != 0 {
        let next = balance(conn)?.checked_add(delta).filter(|v| *v >= 0)
            .ok_or_else(|| AppError::Other(
                "Джекпот уже вошёл в другой турнир. Сначала отмени перенос в нём".into()
            ))?;
        kv_set_i64(conn, "jackpot", next)?;
    }
    for ((kind, player), amount) in target {
        if amount != 0 {
            conn.execute(
                "INSERT INTO prize_ledger(tournament_id, kind, player_id, amount, at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, kind, player, amount, crate::db::now_iso()],
            )?;
        }
    }
    Ok(())
}
