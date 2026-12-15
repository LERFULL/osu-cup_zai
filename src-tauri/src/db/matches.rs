//! Матч: баны, пики, результаты.
//!
//! В базе лежит только журнал действий. Счёт, чей ход и состояние строк
//! маппула считаются из него заново при каждом запросе — поэтому «отменить»
//! это просто удалить хвост журнала, а не откатывать накопленные поля.

mod pool;

use super::lifecycle;
use anyhow::Result;
use rusqlite::{params, Connection};

use crate::model::{EditImpact, Match, MatchAction, MatchRow, MatchState, Phase, RowState};

pub fn get(conn: &Connection, id: i64) -> Result<Match> {
    let mut m = conn.query_row(
        "SELECT * FROM matches WHERE id = ?1",
        params![id],
        super::tournaments::row_to_match,
    )?;
    super::tournaments::fill_scores(conn, &mut m)?;
    Ok(m)
}

pub fn actions(conn: &Connection, match_id: i64) -> Result<Vec<MatchAction>> {
    let mut st = conn.prepare(
        "SELECT n, type, actor_id, slot_label, winner_id, source, at
           FROM match_actions WHERE match_id = ?1 ORDER BY n",
    )?;
    let rows = st.query_map(params![match_id], |r| {
        Ok(MatchAction {
            n: r.get(0)?,
            kind: r.get(1)?,
            actor_id: r.get(2)?,
            slot_label: r.get(3)?,
            winner_id: r.get(4)?,
            source: r.get(5)?,
            at: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Правило матча: взятое на старте, а если матч ещё не начинали — турнирное
/// для его раунда. Внутри начатого матча правило не меняется: правка целевого
/// счёта посреди игры переписала бы уже сыгранное.
fn rule_of(conn: &Connection, m: &Match) -> Result<(i64, i64)> {
    let t = super::tournaments::get(conn, m.tournament_id)?;
    Ok((
        m.target_score
            .unwrap_or_else(|| t.target_score.at_key(&m.bracket, m.round)),
        m.bans_each
            .unwrap_or_else(|| t.bans_per_round.at_key(&m.bracket, m.round)),
    ))
}

pub fn set_pool(conn: &Connection, match_id: i64, pool_id: Option<i64>) -> Result<()> {
    let played: i64 = conn.query_row(
        "SELECT COUNT(*) FROM match_actions WHERE match_id = ?1",
        params![match_id],
        |r| r.get(0),
    )?;
    anyhow::ensure!(
        played == 0,
        "в матче уже есть баны или пики — маппул менять нельзя"
    );

    let m = get(conn, match_id)?;
    lifecycle::editable(conn, m.tournament_id)?;
    anyhow::ensure!(m.status != "finished", "Сыгранный матч уже закреплён за маппулом");
    let before = super::tournaments::snapshot(conn, m.tournament_id)?;
    conn.execute("DELETE FROM match_slots WHERE match_id = ?1", [match_id])?;
    conn.execute(
        "UPDATE matches SET pool_id = ?2, pool_override = (?2 IS NOT NULL) WHERE id = ?1",
        params![match_id, pool_id],
    )?;
    super::tournaments::push_edit(
        conn,
        m.tournament_id,
        "matchPool",
        false,
        &format!("маппул матча «{}»", title_of(conn, &m)?),
        before,
    )?;
    Ok(())
}

/// Обычный старт применяет настройку турнира. Судья может явно указать
/// первого игрока, пока нет ни одного действия.
pub fn start(conn: &Connection, match_id: i64) -> Result<()> {
    let m = get(conn, match_id)?;
    let (a, b) = lifecycle::opponents(&m)?;
    let t = super::tournaments::get(conn, m.tournament_id)?;
    let seed = |pid| t.players.iter().find(|p| p.player_id == pid).and_then(|p| p.seed);
    let first = match t.first_ban.as_str() {
        "higherSeed" => if seed(a) < seed(b) { a } else { b },
        "lowerSeed" => if seed(a) > seed(b) { a } else { b },
        _ => if conn.query_row("SELECT random() < 0", [], |r| r.get::<_, bool>(0))? { a } else { b },
    };
    set_first_ban(conn, match_id, first)
}

pub fn set_first_ban(conn: &Connection, match_id: i64, player_id: i64) -> Result<()> {
    let m = get(conn, match_id)?;
    lifecycle::playing(conn, m.tournament_id)?;
    let (a,b) = lifecycle::opponents(&m)?;
    anyhow::ensure!(a == player_id || b == player_id, "этот игрок не участвует в матче");
    anyhow::ensure!(m.status == "pending" && m.first_ban_by.is_none(), "Матч уже начат");

    let t = super::tournaments::get(conn, m.tournament_id)?;
    let (target, bans) = rule_of(conn, &m)?;
    anyhow::ensure!(target > m.bonus_a.max(m.bonus_b), "Проверь преимущество гранд-финала");
    let pool_id = pool::choose(conn, &m, &t)?;
    conn.execute(
        "UPDATE matches
            SET first_ban_by = ?2, status = 'running', started_at = ?5,
                target_score = ?3, bans_each = ?4, pool_id = ?6,
                pool_order = (SELECT COALESCE(MAX(pool_order), 0) + 1 FROM matches
                               WHERE tournament_id = ?7)
          WHERE id = ?1",
        params![match_id, player_id, target, bans, super::now_iso(), pool_id, t.id],
    )?;
    Ok(())
}

/// Второй игрок матча.
fn other(m: &Match, player_id: i64) -> Option<i64> {
    if m.player_a == Some(player_id) {
        m.player_b
    } else {
        m.player_a
    }
}

/// Счёт матча вместе с преимуществом сетки: матч решается по нему,
/// а покартовая статистика — по чистому счёту.
fn standing(m: &Match) -> (i64, i64) {
    (m.score_a + m.bonus_a, m.score_b + m.bonus_b)
}

/// Считает по журналу, что матчу делать дальше.
///
/// Ходы идут строго по очереди, начиная с назначенного первым: банил
/// первым — пикает первым. Очередь сквозная, банов и пиков вместе, иначе
/// на стыке фаз один и тот же игрок ходил бы дважды подряд. После каждого
/// пика ждём результат: без него следующий ход невозможен.
fn phase_of(m: &Match, bans_total: i64, actions: &[MatchAction]) -> Phase {
    if m.status == "finished" {
        return Phase::Finished { winner: m.winner_id };
    }
    let (Some(first), Some(_)) = (m.first_ban_by, m.pool_id) else {
        return Phase::NotStarted;
    };
    let Some(second) = other(m, first) else {
        return Phase::NotStarted;
    };

    // Чей ход по счёту: чётные достаются первому, нечётные — второму.
    let turn = |n: i64| if n % 2 == 0 { first } else { second };

    let bans = actions.iter().filter(|a| a.kind == "ban").count() as i64;
    if bans < bans_total * 2 {
        return Phase::Ban {
            actor: turn(bans),
            done: bans,
            total: bans_total * 2,
        };
    }

    let picks = actions.iter().filter(|a| a.kind == "pick").count() as i64;
    let results = actions.iter().filter(|a| a.kind == "result").count() as i64;

    // Пик без результата: карта играется прямо сейчас.
    if picks > results {
        let slot_label = actions
            .iter()
            .filter(|a| a.kind == "pick")
            .next_back()
            .map(|a| a.slot_label.clone())
            .unwrap_or_default();
        return Phase::Result { slot_label };
    }

    Phase::Pick {
        actor: turn(bans + picks),
    }
}

/// Тайбрейк открывается, когда обоим осталась одна победа.
fn tiebreaker_open(score_a: i64, score_b: i64, target: i64) -> bool {
    score_a == target - 1 && score_b == target - 1
}

/// Строки маппула с их состоянием.
fn rows_of(
    conn: &Connection,
    m: &Match,
    target: i64,
    actions: &[MatchAction],
) -> Result<Vec<MatchRow>> {
    let slots = pool::slots(conn, m)?;
    let (score_a, score_b) = standing(m);
    let tb_open = tiebreaker_open(score_a, score_b, target);
    let playing = actions
        .iter()
        .filter(|a| a.kind == "pick")
        .next_back()
        .filter(|pick| {
            !actions
                .iter()
                .any(|a| a.kind == "result" && a.slot_label == pick.slot_label)
        })
        .map(|a| a.slot_label.clone());

    let mut out = Vec::with_capacity(slots.len());
    for slot in slots {
        let ban = actions
            .iter()
            .find(|a| a.kind == "ban" && a.slot_label == slot.slot_label);
        let result = actions
            .iter()
            .find(|a| a.kind == "result" && a.slot_label == slot.slot_label);
        let pick = actions
            .iter()
            .find(|a| a.kind == "pick" && a.slot_label == slot.slot_label);

        let state = if let Some(r) = result {
            RowState::Played {
                winner: r.winner_id,
                n: r.n,
            }
        } else if playing.as_deref() == Some(slot.slot_label.as_str()) {
            RowState::Playing {
                by: pick.and_then(|p| p.actor_id),
            }
        } else if let Some(b) = ban {
            RowState::Banned {
                by: b.actor_id,
                n: b.n,
            }
        } else if slot.beatmap.is_none() {
            RowState::Locked { hint: "В слоте нет карты".into() }
        } else if slot.mod_tag == "TB" && !tb_open {
            RowState::Locked {
                hint: "Откроется при равном счёте в шаге от победы".to_string(),
            }
        } else {
            RowState::Free
        };

        out.push(MatchRow {
            slot_label: slot.slot_label,
            mod_tag: slot.mod_tag,
            beatmap: slot.beatmap,
            star_rating_with_mods: slot.star_rating_with_mods,
            state,
        });
    }
    Ok(out)
}

/// Всё состояние экрана матча.
pub fn state(conn: &Connection, match_id: i64) -> Result<MatchState> {
    let m = get(conn, match_id)?;
    let t = super::tournaments::get(conn, m.tournament_id)?;
    let (target, bans) = rule_of(conn, &m)?;

    let actions = actions(conn, match_id)?;
    let phase = phase_of(&m, bans, &actions);
    let rows = rows_of(conn, &m, target, &actions)?;

    // Матчпоинт — это «осталась одна победа», а у доигранного матча впереди
    // ничего не осталось: у проигравшего при 4:3 метка висела бы как насмешка.
    let (score_a, score_b) = standing(&m);
    let mut match_point = Vec::new();
    if !matches!(phase, Phase::Finished { .. }) {
        if score_a == target - 1 {
            match_point.extend(m.player_a);
        }
        if score_b == target - 1 {
            match_point.extend(m.player_b);
        }
    }

    Ok(MatchState {
        tournament_name: t.name.clone(),
        tournament_status: t.status.clone(),
        imported: t.imported,
        first_ban_rule: t.first_ban.clone(),
        players: t
            .players
            .iter()
            .filter(|p| Some(p.player_id) == m.player_a || Some(p.player_id) == m.player_b)
            .cloned()
            .collect(),
        rows,
        actions,
        phase,
        target,
        match_point,
        match_info: m,
    })
}

// ──────────────────────────────────────────────────────────── действия

/// Дописывает действие в конец журнала. Номера идут строго с единицы
/// без пропусков — на этом держится и отмена, и нумерация в интерфейсе.
fn push(
    conn: &Connection,
    match_id: i64,
    kind: &str,
    actor: Option<i64>,
    slot_label: &str,
    winner: Option<i64>,
) -> Result<()> {
    let n: i64 = conn.query_row(
        "SELECT COALESCE(MAX(n), 0) + 1 FROM match_actions WHERE match_id = ?1",
        params![match_id],
        |r| r.get(0),
    )?;
    conn.execute(
        "INSERT INTO match_actions (match_id, n, type, actor_id, slot_label, winner_id, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, datetime('now'))",
        params![match_id, n, kind, actor, slot_label, winner],
    )?;
    Ok(())
}

/// Строка должна быть в маппуле и ещё свободна: банить забаненное или
/// пикать сыгранное — это ошибка ввода, а не состояние матча.
fn free_row(state: &MatchState, slot_label: &str) -> Result<()> {
    let row = state
        .rows
        .iter()
        .find(|r| r.slot_label == slot_label)
        .ok_or_else(|| anyhow::anyhow!("в маппуле нет строки {slot_label}"))?;

    anyhow::ensure!(row.beatmap.is_some(), "В слоте {slot_label} нет карты");
    match row.state {
        RowState::Free => Ok(()),
        RowState::Locked { .. } => Err(anyhow::anyhow!("{slot_label} ещё закрыт")),
        _ => Err(anyhow::anyhow!("{slot_label} уже разыгран")),
    }
}

pub fn ban(conn: &Connection, match_id: i64, slot_label: &str) -> Result<()> {
    let st = state(conn, match_id)?;
    lifecycle::playing(conn, st.match_info.tournament_id)?;
    let Phase::Ban { actor, .. } = st.phase else {
        anyhow::bail!("сейчас не фаза банов");
    };
    free_row(&st, slot_label)?;
    super::atomic(conn, || {
        pool::freeze(conn, &st.match_info)?;
        push(conn, match_id, "ban", Some(actor), slot_label, None)
    })
}

pub fn pick(conn: &Connection, match_id: i64, slot_label: &str) -> Result<()> {
    let st = state(conn, match_id)?;
    lifecycle::playing(conn, st.match_info.tournament_id)?;
    let Phase::Pick { actor } = st.phase else {
        anyhow::bail!("сейчас не фаза пиков");
    };
    free_row(&st, slot_label)?;
    super::atomic(conn, || {
        pool::freeze(conn, &st.match_info)?;
        push(conn, match_id, "pick", Some(actor), slot_label, None)
    })
}

/// Кто выиграл текущую карту. Если после этого набралась победа —
/// матч закрывается и победитель уходит дальше по сетке.
pub fn result(conn: &Connection, match_id: i64, winner_id: i64) -> Result<()> {
    let st = state(conn, match_id)?;
    lifecycle::playing(conn, st.match_info.tournament_id)?;
    let Phase::Result { slot_label } = st.phase else {
        anyhow::bail!("сейчас нечего засчитывать: карта не пикнута");
    };

    let m = &st.match_info;
    anyhow::ensure!(
        m.player_a == Some(winner_id) || m.player_b == Some(winner_id),
        "этот игрок не участвует в матче"
    );

    anyhow::ensure!(st.rows.iter().any(|r| r.slot_label == slot_label && r.beatmap.is_some()),
        "В выбранном слоте нет карты");
    super::atomic(conn, || {
        push(conn, match_id, "result", None, &slot_label, Some(winner_id))?;
        let (sa, sb) = standing(m);
        let total = if m.player_a == Some(winner_id) { sa } else { sb };
        if total + 1 >= st.target {
            close(conn, m, winner_id, false)?;
        }
        Ok(())
    })
}

/// Отменяет последнее действие. Нажимать можно сколько угодно раз подряд:
/// журнал укорачивается с конца, а состояние считается заново.
pub fn undo(conn: &Connection, match_id: i64) -> Result<()> {
    super::atomic(conn, || undo_inner(conn, match_id))
}

fn undo_inner(conn: &Connection, match_id: i64) -> Result<()> {
    let m = get(conn, match_id)?;
    super::tournaments::ensure_local(conn, m.tournament_id)?;
    let status = super::tournaments::status_of(conn, m.tournament_id)?;
    anyhow::ensure!(status == "running" || (status == "finished" && m.status == "finished"),
        "Нельзя менять журнал матча в текущем состоянии турнира");
    anyhow::ensure!(!m.is_manual_edit && !m.is_walkover,
        "Ручной результат отмени через журнал правок");
    let last: Option<i64> = conn
        .query_row(
            "SELECT MAX(n) FROM match_actions WHERE match_id = ?1",
            params![match_id],
            |r| r.get(0),
        )
        .ok()
        .flatten();

    let Some(n) = last else {
        return Ok(());
    };

    conn.execute(
        "DELETE FROM match_actions WHERE match_id = ?1 AND n = ?2",
        params![match_id, n],
    )?;

    // Матч мог быть закрыт этим действием — открываем обратно вместе
    // с местами в следующих матчах сетки.
    reopen(conn, match_id)?;
    Ok(())
}

/// Закрывает матч и продвигает победителя по сетке. Если этот матч был
/// последним — закрывает и турнир: искать «завершить» глазами не нужно.
fn close(conn: &Connection, m: &Match, winner_id: i64, walkover: bool) -> Result<()> {
    let (target, bans) = rule_of(conn, m)?;
    if !walkover {
        pool::freeze(conn, m)?;
        // Ручной счёт можно записать прямо из сетки, минуя первый бан.
        // Такой матч тоже расходует свой пул. При исправлении уже сыгранного
        // матча сохраняем исходное место в очереди.
        if m.pool_id.is_some() {
            conn.execute(
                "UPDATE matches SET pool_order = (
                    SELECT COALESCE(MAX(pool_order), 0) + 1 FROM matches WHERE tournament_id = ?2
                 ) WHERE id = ?1 AND pool_order IS NULL",
                params![m.id, m.tournament_id],
            )?;
        }
    }
    conn.execute(
        "UPDATE matches
            SET status = 'finished', winner_id = ?2, is_walkover = ?3,
                finished_at = ?4, target_score = ?5, bans_each = ?6
          WHERE id = ?1",
        params![m.id, winner_id, walkover, super::now_iso(), target, bans],
    )?;
    if m.winner_id != Some(winner_id) {
        super::tournaments::promote(conn, m.id)?;
        super::tournaments::advance_walkovers(conn, m.tournament_id)?;
    }
    lifecycle::bracket(conn, m.tournament_id)?;
    if super::tournaments::status_of(conn, m.tournament_id)? == "finished" {
        super::tournaments::reopen_if_finished(conn, m.tournament_id)?;
        if super::tournaments::status_of(conn, m.tournament_id)? == "finished" {
            super::tournaments::settle(conn, m.tournament_id)?;
        }
    } else {
        super::tournaments::finish_if_done(conn, m.tournament_id)?;
    }
    Ok(())
}

/// Возвращает матч в игру: убирает его результат и вычищает игроков,
/// которых он успел рассадить по следующим матчам.
fn reopen(conn: &Connection, match_id: i64) -> Result<()> {
    let m = get(conn, match_id)?;
    let Some(winner) = m.winner_id else {
        return Ok(());
    };
    let loser = if m.player_a == Some(winner) {
        m.player_b
    } else {
        m.player_a
    };

    for (next, who) in [(m.next_win_slot, Some(winner)), (m.next_lose_slot, loser)] {
        let (Some(next), Some(who)) = (next, who) else {
            continue;
        };
        // Если следующий матч уже сыгран, откат сломал бы его историю.
        let started: i64 = conn.query_row(
            "SELECT COUNT(*) FROM matches WHERE id = ?1 AND (status <> 'pending'
                OR lobby_id IS NOT NULL OR EXISTS (SELECT 1 FROM lobby_games WHERE match_id = ?1)
                OR EXISTS (SELECT 1 FROM match_actions WHERE match_id = ?1))",
            params![next],
            |r| r.get(0),
        )?;
        anyhow::ensure!(
            started == 0,
            "Следующий матч уже начали или привязали к лобби. Сначала отмени его или сними привязку"
        );

        conn.execute(
            "UPDATE matches
                SET player_a = CASE WHEN player_a = ?2 THEN NULL ELSE player_a END,
                    player_b = CASE WHEN player_b = ?2 THEN NULL ELSE player_b END
              WHERE id = ?1",
            params![next, who],
        )?;
    }

    conn.execute(
        "UPDATE matches
            SET status = 'running', winner_id = NULL, is_walkover = 0, finished_at = NULL
          WHERE id = ?1",
        params![match_id],
    )?;

    clear_best(conn, match_id)?;
    // Этот матч мог быть последним в сетке — тогда турнир уже подвёл итоги.
    super::tournaments::reopen_if_finished(conn, m.tournament_id)?;
    Ok(())
}

pub fn walkover(conn: &Connection, match_id: i64, winner_id: i64, emergency: bool) -> Result<()> {
    correct_result(conn, match_id, winner_id, None, emergency)
}

pub fn set_manual_result(
    conn: &Connection, match_id: i64, winner_id: i64, score_a: i64, score_b: i64, emergency: bool,
) -> Result<()> {
    correct_result(conn, match_id, winner_id, Some((score_a, score_b)), emergency)
}

/// Ручной счёт задаётся с учётом преимущества сетки. В журнал попадают
/// только реальные победы на картах, поэтому бонус не оплачивается дважды.
fn correct_result(
    conn: &Connection, match_id: i64, winner_id: i64, scores: Option<(i64,i64)>, emergency: bool,
) -> Result<()> {
    super::atomic(conn, || {
        let m = get(conn, match_id)?;
        lifecycle::correction(conn, &m, emergency)?;
        let (a, b) = lifecycle::opponents(&m)?;
        anyhow::ensure!(winner_id == a || winner_id == b, "Этот игрок не участвует в матче");
        let title = title_of(conn, &m)?;
        let (kind, note) = if let Some((sa, sb)) = scores {
            let (target, _) = rule_of(conn, &m)?;
            anyhow::ensure!((1..=16).contains(&target)
                && (m.bonus_a..=target).contains(&sa) && (m.bonus_b..=target).contains(&sb)
                && ((winner_id == a && sa == target && sb < sa)
                 || (winner_id == b && sb == target && sa < sb)),
                "Победитель должен первым набрать {target} с учётом преимущества сетки");
            ("matchResult", format!("ручной счёт в «{title}»: {sa}:{sb}"))
        } else {
            ("matchWalkover", format!("техпобеда в «{title}»: {}", nickname(conn, winner_id)))
        };

        let before = super::tournaments::snapshot(conn, m.tournament_id)?;
        if m.winner_id.is_some() && m.winner_id != Some(winner_id) {
            withdraw(conn, &m)?;
        }
        conn.execute("DELETE FROM match_actions WHERE match_id = ?1", [match_id])?;
        conn.execute("UPDATE matches SET is_manual_edit = ?2 WHERE id = ?1",
                     params![match_id, scores.is_some()])?;
        if let Some((sa,sb)) = scores {
            for (winner, count) in [(a, sa - m.bonus_a), (b, sb - m.bonus_b)] {
                for _ in 0..count {
                    push(conn, match_id, "result", None, "—", Some(winner))?;
                }
            }
        } else {
            discard_lobby(conn, match_id)?;
            clear_best(conn, match_id)?;
        }
        close(conn, &m, winner_id, scores.is_none())?;
        super::tournaments::push_edit(conn, m.tournament_id, kind, true, &note, before)?;
        Ok(())
    })
}

// ──────────────────────────────────────────────────── аварийная правка

fn nickname(conn: &Connection, player_id: i64) -> String {
    conn.query_row(
        "SELECT nickname FROM players WHERE id = ?1",
        params![player_id],
        |r| r.get(0),
    )
    .unwrap_or_else(|_| "игрок".to_string())
}

/// Название матча так, как он подписан на сетке.
pub fn title_of(conn: &Connection, m: &Match) -> Result<String> {
    let last: i64 = conn.query_row(
        "SELECT COALESCE(MAX(round), 0) FROM matches WHERE tournament_id = ?1 AND bracket = ?2",
        params![m.tournament_id, m.bracket],
        |r| r.get(0),
    )?;
    let siblings: i64 = conn.query_row(
        "SELECT COUNT(*) FROM matches
          WHERE tournament_id = ?1 AND bracket = ?2 AND round = ?3",
        params![m.tournament_id, m.bracket, m.round],
        |r| r.get(0),
    )?;

    let title = super::tournaments::round_title(&m.bracket, m.round, last);
    Ok(if siblings > 1 {
        format!("{title}, матч {}", m.slot_in_bracket + 1)
    } else {
        title
    })
}

/// Матчи, куда этот уже отправил игроков: обход сетки вперёд.
fn forward(conn: &Connection, match_id: i64) -> Result<Vec<i64>> {
    let m = get(conn, match_id)?;
    let mut out: Vec<i64> = Vec::new();

    let Some(winner) = m.winner_id else {
        return Ok(out);
    };
    let loser = if m.player_a == Some(winner) {
        m.player_b
    } else {
        m.player_a
    };

    for (next, who) in [(m.next_win_slot, Some(winner)), (m.next_lose_slot, loser)] {
        let (Some(next), Some(_)) = (next, who) else {
            continue;
        };
        if !out.contains(&next) {
            out.push(next);
        }
        for deeper in forward(conn, next)? {
            if !out.contains(&deeper) {
                out.push(deeper);
            }
        }
    }
    Ok(out)
}

/// Что случится, если снести результат этого матча.
///
/// Список считается обходом сетки, а не пишется руками: «сбросятся три матча»
/// без их названий — это не предупреждение, а страшилка.
pub fn impact(conn: &Connection, match_id: i64) -> Result<EditImpact> {
    let m = get(conn, match_id)?;
    let ahead = forward(conn, match_id)?;

    let mut touched = vec![match_id];
    touched.extend(ahead.iter().copied());

    let mut titles = Vec::new();
    let mut players: Vec<String> = Vec::new();
    let mut maps = 0i64;

    for id in &touched {
        let other = get(conn, *id)?;
        if *id != match_id {
            titles.push(title_of(conn, &other)?);
        }
        maps += conn.query_row(
            "SELECT COUNT(*) FROM match_actions WHERE match_id = ?1 AND type = 'result'",
            params![id],
            |r| r.get::<_, i64>(0),
        )?;
        for who in [other.player_a, other.player_b].into_iter().flatten() {
            let nick = nickname(conn, who);
            if !players.contains(&nick) {
                players.push(nick);
            }
        }
    }

    // Проигравший этого матча возвращается в турнир: он ещё не проигрывал.
    let mut returns = Vec::new();
    if let Some(winner) = m.winner_id {
        let loser = if m.player_a == Some(winner) {
            m.player_b
        } else {
            m.player_a
        };
        if let (Some(loser), Some(_)) = (loser, m.next_lose_slot) {
            returns.push(format!(
                "{} вернётся из нижней сетки в турнир без поражения",
                nickname(conn, loser)
            ));
        }
    }

    let status = super::tournaments::status_of(conn, m.tournament_id)?;
    Ok(EditImpact {
        matches: titles,
        players,
        maps,
        returns,
        reopens_tournament: status == "finished",
    })
}

/// Возвращает матч в `pending` и снимает всё, что он успел раздать вперёд.
///
/// Матчи, куда игрок уже прошёл, сбрасываются каскадом: оставить их значит
/// держать в сетке результаты матчей, которых больше нет.
fn discard_lobby(conn: &Connection, match_id: i64) -> Result<()> {
    conn.execute("DELETE FROM lobby_games WHERE match_id = ?1", [match_id])?;
    conn.execute("UPDATE matches SET lobby_id = NULL WHERE id = ?1", [match_id])?;
    Ok(())
}

fn clear_best(conn: &Connection, match_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE tournaments SET prize = json_set(prize, '$.bestMatchId', NULL)
          WHERE id = (SELECT tournament_id FROM matches WHERE id = ?1)
            AND json_extract(prize, '$.bestMatchId') = ?1", [match_id],
    )?;
    Ok(())
}

/// Удаляем только места, доставшиеся от данного матча. Соперник из другой
/// ветки остаётся ждать следующего победителя даже при схождении обеих веток.
fn withdraw(conn: &Connection, m: &Match) -> Result<()> {
    let Some(winner) = m.winner_id else { return Ok(()) };
    let loser = other(m, winner);
    for (next, who) in [(m.next_win_slot, Some(winner)), (m.next_lose_slot, loser)] {
        let (Some(next), Some(who)) = (next, who) else { continue };
        let child = get(conn, next)?;
        anyhow::ensure!(child.tournament_id == m.tournament_id &&
            (child.player_a == Some(who) || child.player_b == Some(who)),
            "Место в следующем матче изменено. Сначала отмени замену игрока");
        wipe(conn, next)?;
        conn.execute(
            "UPDATE matches
                SET player_a = CASE WHEN player_a = ?2 THEN NULL ELSE player_a END,
                    player_b = CASE WHEN player_b = ?2 THEN NULL ELSE player_b END
              WHERE id = ?1",
            params![next, who],
        )?;
    }
    Ok(())
}

fn wipe(conn: &Connection, match_id: i64) -> Result<()> {
    let m = get(conn, match_id)?;
    withdraw(conn, &m)?;
    discard_lobby(conn, match_id)?;
    clear_best(conn, match_id)?;
    conn.execute("DELETE FROM match_slots WHERE match_id = ?1", [match_id])?;
    conn.execute(
        "DELETE FROM match_actions WHERE match_id = ?1",
        params![match_id],
    )?;
    // Маппул остаётся: снос результата — это «переиграть», а не «выбрать заново».
    // Лобби, наоборот, снимаем: переигрывать будут в новом, а старое отдало бы
    // эфиру результаты матча, которого больше нет.
    conn.execute(
        "UPDATE matches
            SET status = 'pending', winner_id = NULL, is_walkover = 0, is_manual_edit = 0,
                first_ban_by = NULL, started_at = NULL, finished_at = NULL,
                target_score = NULL, bans_each = NULL, lobby_id = NULL, pool_order = NULL
          WHERE id = ?1",
        params![match_id],
    )?;
    Ok(())
}

/// Снос результата: матч можно переиграть.
pub fn reset(conn: &Connection, match_id: i64, emergency: bool) -> Result<()> {
    super::atomic(conn, || reset_inner(conn, match_id, emergency))
}

fn reset_inner(conn: &Connection, match_id: i64, emergency: bool) -> Result<()> {
    let m = get(conn, match_id)?;
    lifecycle::correction(conn, &m, emergency)?;
    let live = true;
    let before = super::tournaments::snapshot(conn, m.tournament_id)?;

    wipe(conn, match_id)?;
    // Проход без игры мог быть настоящим: если соперника в сетке нет,
    // матч закроется снова сам.
    super::tournaments::advance_walkovers(conn, m.tournament_id)?;
    super::tournaments::reopen_if_finished(conn, m.tournament_id)?;

    super::tournaments::push_edit(
        conn,
        m.tournament_id,
        "matchReset",
        live,
        &format!("снесён результат «{}»", title_of(conn, &m)?),
        before,
    )?;
    Ok(())
}

/// Замена участника в конкретном месте сетки.
///
/// Работает вперёд, а не назад: сыгранные матчи остаются за прежним игроком.
/// Поэтому и меняем только в неначатом матче — иначе журнал банов оказался бы
/// от одного игрока, а счёт от другого.
pub fn replace_player(
    conn: &Connection,
    match_id: i64,
    slot: &str,
    player_id: i64,
    emergency: bool,
) -> Result<()> {
    super::atomic(conn, || replace_inner(conn, match_id, slot, player_id, emergency))
}

fn replace_inner(
    conn: &Connection, match_id: i64, slot: &str, player_id: i64, emergency: bool,
) -> Result<()> {
    anyhow::ensure!(slot == "a" || slot == "b", "непонятное место в матче");

    let m = get(conn, match_id)?;
    let live = super::tournaments::structural(conn, m.tournament_id, emergency)?;
    let was = if slot == "a" { m.player_a } else { m.player_b }
        .ok_or_else(|| anyhow::anyhow!("Место ожидает участника предыдущего матча"))?;

    let started: i64 = conn.query_row(
        "SELECT COUNT(*) FROM match_actions WHERE match_id = ?1",
        params![match_id],
        |r| r.get(0),
    )?;
    anyhow::ensure!(
        started == 0 && m.status == "pending",
        "матч уже играли — сначала снеси его результат"
    );

    // Два места одного игрока в сетке — это уже не сетка.
    let inside: i64 = conn.query_row(
        "SELECT COUNT(*) FROM tournament_players WHERE tournament_id = ?1 AND player_id = ?2",
        params![m.tournament_id, player_id],
        |r| r.get(0),
    )?;
    anyhow::ensure!(
        inside == 0,
        "этот игрок уже в турнире — у него было бы два места в сетке"
    );

    let before = super::tournaments::snapshot(conn, m.tournament_id)?;

    if live {
        // Сыгранные матчи и призовые остаются у прежнего участника.
        let taken: Vec<String> = super::tournaments::players_of(conn, m.tournament_id)?
            .into_iter().map(|p| p.color).collect();
        let color = super::players::free_color(conn, &taken);
        conn.execute(
            "INSERT INTO tournament_players (tournament_id, player_id, color, seed)
             VALUES (?1, ?2, ?3, ?4)",
            params![m.tournament_id, player_id, color, taken.len() as i64 + 1],
        )?;
    } else {
        // До старта это замена одного места, размер сетки и сид сохраняются.
        let changed = conn.execute(
            "UPDATE tournament_players SET player_id = ?3, is_rookie = 0
              WHERE tournament_id = ?1 AND player_id = ?2",
            params![m.tournament_id, was, player_id],
        )?;
        anyhow::ensure!(changed == 1, "Прежнего игрока нет в составе");
    }
    let sql = if slot == "a" {
        "UPDATE matches SET player_a = ?2 WHERE id = ?1"
    } else {
        "UPDATE matches SET player_b = ?2 WHERE id = ?1"
    };
    conn.execute(sql, params![match_id, player_id])?;
    lifecycle::bracket(conn, m.tournament_id)?;

    super::tournaments::push_edit(
        conn,
        m.tournament_id,
        "playerSwap",
        live,
        &format!(
            "в «{}» вместо {} играет {}",
            title_of(conn, &m)?,
            nickname(conn, was),
            nickname(conn, player_id)
        ),
        before,
    )?;
    Ok(())
}

