// Сценарии из аудита 0488199. Каждая проверка использует изолированную базу.
use super::*;
use crate::db::{air, prize as money, Db};
use crate::model::{PrizeConfig, PrizeEngineCfg};

fn single(c: &mut Connection) -> (i64, i64, i64, i64, i64) {
    let t = tournament(c, &["Alpha", "Beta"]);
    let p = pool_with_tb(c);
    tournaments::set_pools(c, t, &[p]).unwrap();
    let m = tournaments::bracket_of(c, t).unwrap().matches[0].clone();
    (t, p, m.id, m.player_a.unwrap(), m.player_b.unwrap())
}

fn places(sum: i64) -> PrizeConfig {
    PrizeConfig {
        fund: sum,
        engine: PrizeEngineCfg::places(vec![60, 40]),
        ..Default::default()
    }
}

fn record_game(c: &Connection, mid: i64) {
    // Фикстура может восстанавливать уже сыгранный матч со статистикой.
    c.execute("UPDATE matches SET lobby_id = 11 WHERE id = ?1", [mid]).unwrap();
    air::save_lobby_game(c, mid, &air::LobbyGameSave {
        game_id: 1234, beatmap_id: Some(42), beatmapset_id: None,
        title: Some("Test".to_owned()), start_time: None, end_time: None,
        mods: vec![], total_length: Some(99),
        scores: vec![air::LobbyScoreSave {
            osu_user_id: Some(123), total_score: 901, accuracy: None, max_combo: None,
            passed: true, rank: None, mods: vec![], great: None, ok: None,
            meh: None, miss: None
        }],
    }).unwrap();
}

fn lobby_counts(c: &Connection) -> (i64,i64) {
    c.query_row("SELECT (SELECT COUNT(*) FROM lobby_games), (SELECT COUNT(*) FROM lobby_scores)",
        [], |r| Ok((r.get(0)?,r.get(1)?))).unwrap()
}

// Новый каталог на каждый вызов. Никогда не открываем базу пользователя.
struct Temp(std::path::PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("osucup-qa-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        if self.0.parent() == Some(std::env::temp_dir().as_path())
            && self.0.file_name().unwrap().to_string_lossy().starts_with("osucup-qa-") {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[test]
fn d01_failed_import_preserves_active_and_disk_database() {
    let dir = Temp::new();
    let path = dir.0.join("osucup.sqlite");
    let db = Db::open(&path).unwrap();
    db.with(|c| { players::create(c, "Original", None, None)?; Ok(()) }).unwrap();
    let valid = db.with(|c| Ok(history::export_database(c, &dir.0, &path, false)?)).unwrap();
    let bytes = std::fs::read(valid).unwrap();
    // Обычная незавершённая копия, сохранившая первые 100 байт файла SQLite.
    let result = history::import_database(&db, &path, &base64_for_test(&bytes[..100]));
    let active = db.with(|c| Ok(c.query_row("SELECT COUNT(*) FROM players", [], |r| r.get::<_,i64>(0))?)).ok();
    drop(db);
    let disk = Db::open(&path).ok().and_then(|d| d.with(|c|
        Ok(c.query_row("SELECT COUNT(*) FROM players", [], |r| r.get::<_,i64>(0))?)).ok());
    assert_eq!((result.is_err(), active, disk), (true,Some(1),Some(1)));
}

#[test]
fn d02_reject_unrelated_valid_sqlite() {
    let dir = Temp::new();
    let path = dir.0.join("osucup.sqlite");
    let other = dir.0.join("other.db");
    let db = Db::open(&path).unwrap();
    db.with(|c| { players::create(c, "Original", None, None)?; Ok(()) }).unwrap();
    Connection::open(&other).unwrap().execute_batch("CREATE TABLE receipts(amount INTEGER);").unwrap();
    let data = base64_for_test(&std::fs::read(other).unwrap());
    let result = history::import_database(&db, &path, &data);
    let active = db.with(|c| Ok(c.query_row("SELECT COUNT(*) FROM players", [], |r| r.get::<_,i64>(0))?)).ok();
    assert_eq!((result.is_err(),active), (true,Some(1)));
}

#[test]
fn d03_backups_have_unique_names() {
    let dir = Temp::new();
    let path = dir.0.join("osucup.sqlite");
    let db = Db::open(&path).unwrap();
    for i in 0..3 {
        db.with(|c| {
            players::create(c, &format!("p{i}"), None, None)?;
            history::backup_database(c,&dir.0,&path)?;
            Ok(())
        }).unwrap();
    }
    assert_eq!(history::list_backups(&dir.0).unwrap().len(),3);
}

#[test]
fn d04_resume_interrupted_schema_upgrade() {
    let dir = Temp::new();
    let path = dir.0.join("osucup.sqlite");
    {
        let c = Connection::open(&path).unwrap();
        for i in 1..=3 { c.execute_batch(migration(i)).unwrap(); }
        c.execute_batch("PRAGMA user_version = 3").unwrap();
        // Эмуляция остановки после первого завершённого ALTER из v4.
        c.execute_batch(migration(4).split_once(';').unwrap().0).unwrap();
    }
    let r = Db::open(&path);
    assert!(r.is_ok(), "upgrade cannot resume: {:?}", r.err());
}

#[test]
fn d05_future_schema_requires_explicit_compatibility() {
    let dir = Temp::new();
    let path = dir.0.join("osucup.sqlite");
    Db::open(&path).unwrap().with(|c| {
        c.pragma_update(None, "user_version", crate::db::TARGET_VERSION + 1)?;
        Ok(())
    }).unwrap();
    assert!(Db::open(&path).is_err(), "открылась база более новой версии");
}

#[test]
fn u01_undo_fund_edit_restores_value() {
    let mut c = db();
    let t = seeded_tournament(&mut c,&["A","B"]);
    money::set_config(&c,t,&places(1000),false).unwrap();
    money::set_config(&c,t,&places(2000),false).unwrap();
    tournaments::undo_last_edit(&c,t).unwrap();
    assert_eq!(tournaments::get(&c,t).unwrap().prize.unwrap().fund,1000);
}

#[test]
fn u02_undo_color_preserves_rookie() {
    let mut c = db();
    let (t,_,_,a,_) = single(&mut c);
    money::set_rookie(&c,t,a,true).unwrap();
    tournaments::set_player_color(&c,t,a,"#123456").unwrap();
    tournaments::undo_last_edit(&c,t).unwrap();
    let p = tournaments::players_of(&c,t).unwrap();
    assert!(p.iter().find(|p| p.player_id==a).unwrap().is_rookie, "rookie flag lost");
}

#[test]
fn u03_undo_color_preserves_lobby_stats() {
    let mut c = db();
    let (t,_,mid,a,_) = single(&mut c);
    record_game(&c, mid);
    assert_eq!(lobby_counts(&c),(1,1));
    tournaments::set_player_color(&c,t,a,"#123456").unwrap();
    tournaments::undo_last_edit(&c,t).unwrap();
    assert_eq!(lobby_counts(&c),(1,1));
}

#[test]
fn u04_undo_must_notice_replaced_action_of_same_length() {
    let mut c = db();
    let (mid,a,_) = ready_match(&mut c);
    let t = matches::get(&c,mid).unwrap().tournament_id;
    matches::ban(&c,mid,"NM1").unwrap();
    tournaments::set_player_color(&c,t,a,"#123456").unwrap();
    matches::undo(&c,mid).unwrap();
    matches::ban(&c,mid,"NM2").unwrap();
    let _ = tournaments::undo_last_edit(&c,t);
    assert_eq!(matches::actions(&c,mid).unwrap()[0].slot_label,"NM2");
}

#[test]
fn u05_undo_color_after_stop_preserves_stopped_state() {
    let mut c = db();
    let (t,_,_,a,_) = single(&mut c);
    tournaments::set_player_color(&c,t,a,"#123456").unwrap();
    tournaments::stop(&c,t).unwrap();
    let _ = tournaments::undo_last_edit(&c,t);
    assert_eq!(tournaments::status_of(&c,t).unwrap(),"stopped");
}

#[test]
fn m01_changing_winner_does_not_duplicate_players() {
    let mut c = db();
    let (mid,a,b) = ready_match(&mut c);
    let m = matches::get(&c,mid).unwrap();
    play_out(&c,m.pool_id.unwrap(),mid,a);
    // Аварийная смена победителя до игры обоих следующих матчей.
    matches::set_manual_result(&c,mid,b,0,2,true).unwrap();
    let up = matches::get(&c,m.next_win_slot.unwrap()).unwrap();
    let low = matches::get(&c,m.next_lose_slot.unwrap()).unwrap();
    let seats = |m: &crate::model::Match| [m.player_a,m.player_b].into_iter().flatten().collect::<Vec<_>>();
    assert_eq!((seats(&up),seats(&low)), (vec![b],vec![a]));
}

#[test]
fn m02_changing_final_winner_updates_standings() {
    let mut c = db();
    let (t,p,mid,a,b) = single(&mut c);
    play_out(&c,p,mid,a);
    matches::set_manual_result(&c,mid,b,0,2,true).unwrap();
    let m = matches::get(&c,mid).unwrap();
    let winner = tournaments::players_of(&c,t).unwrap().into_iter().find(|x|x.placement==Some(1)).unwrap();
    assert_eq!(m.winner_id,Some(winner.player_id));
}

#[test]
fn m03_stopped_tournament_rejects_existing_match_actions() {
    let mut c = db();
    let (mid,_,_) = ready_match(&mut c);
    let t = matches::get(&c,mid).unwrap().tournament_id;
    tournaments::stop(&c,t).unwrap();
    let result = matches::ban(&c,mid,"NM1");
    assert!(result.is_err(), "ban stored after stop, action count = {}", matches::actions(&c,mid).unwrap().len());
}

#[test]
fn m04_grand_advantage_survives_target_change_safely() {
    let mut c = db();
    let t = seeded_tournament(&mut c,&["A","B","C","D"]);
    tournaments::set_grand_advantage(&c,t,1).unwrap();
    let _ = tournaments::set_rules(&c,t,&ByRound::new(1),&ByRound::new(0),"random",true);
    let tour = tournaments::get(&c,t).unwrap();
    assert!(tour.target_score.at_key("grand",1)>tour.grand_advantage,
            "target={}, bonus={}",tour.target_score.at_key("grand",1),tour.grand_advantage);
}

#[test]
fn m05_reject_contradictory_manual_result() {
    let mut c = db();
    let (_,_,mid,a,_) = single(&mut c);
    assert!(matches::set_manual_result(&c,mid,a,0,2,true).is_err(),"A won with score 0:2");
}

#[test]
fn m06_match_menu_requires_confirmed_emergency_edit() {
    for manual in [true, false] {
        let mut c = db();
        let (_,_,mid,a,_) = single(&mut c);
        matches::set_first_ban(&c,mid,a).unwrap();
        let edit = |confirmed| if manual {
            matches::set_manual_result(&c,mid,a,2,0,confirmed)
        } else {
            matches::walkover(&c,mid,a,confirmed)
        };
        assert!(edit(false).is_err());
        edit(true).unwrap();
        let m = matches::get(&c,mid).unwrap();
        assert_eq!((m.winner_id, m.is_walkover), (Some(a), !manual));
    }
}

#[test]
fn m07_empty_slot_is_not_playable() {
    let mut c = db();
    let (t,p,mid,a,_) = single(&mut c);
    let sid = pools::get(&c,p).unwrap().slots[0].id;
    pools::set_slot_beatmap(&c,sid,None).unwrap();
    tournaments::set_rules(&c,t,&ByRound::new(2),&ByRound::new(0),"random",true).unwrap();
    matches::set_first_ban(&c,mid,a).unwrap();
    if matches::pick(&c,mid,"NM1").is_err() {return;}
    let _ = matches::result(&c,mid,a);
    assert_eq!(matches::get(&c,mid).unwrap().score_a,0);
}

#[test]
fn m08_seeded_cannot_already_have_winner() {
    let mut c = db();
    let t = seeded_tournament(&mut c, &["A","B"]);
    let m = tournaments::bracket_of(&c,t).unwrap().matches.remove(0);
    if matches::walkover(&c,m.id,m.player_a.unwrap(),false).is_err() {return;}
    tournaments::confirm(&c,t).unwrap();
    let br = tournaments::bracket_of(&c,t).unwrap();
    assert!(!(br.tournament.status=="running" && br.matches.iter().all(|m| m.status=="finished")),
            "confirmed a running tournament with every match done");
}

#[test]
fn m09_merge_must_not_put_player_in_two_open_matches() {
    let mut c = db();
    let t = tournament(&mut c, &["A","B","C","D"]);
    let open = tournaments::bracket_of(&c,t).unwrap().matches;
    let a = open[0].player_a.unwrap();
    let b = open[1].player_a.unwrap();
    if players::merge(&c,a,b).is_err() {return;}
    let after = tournaments::bracket_of(&c,t).unwrap().matches;
    assert_eq!(after.iter().filter(|m|m.player_a==Some(a)||m.player_b==Some(a)).count(),1);
}

#[test]
fn m10_grand_cannot_finish_only_in_memory() {
    let mut c = db();
    let t = seeded_tournament(&mut c,&["A","B","C","D"]);
    let p = pool_with_tb(&c);
    tournaments::set_pools(&c,t,&[p]).unwrap();
    tournaments::set_grand_advantage(&c,t,1).unwrap();
    if tournaments::set_rules(&c,t,&ByRound::new(1),&ByRound::new(0),"random",true).is_err(){return;}
    if tournaments::confirm(&c,t).is_err(){return;}
    for _ in 0..6 {
        let br = tournaments::bracket_of(&c,t).unwrap();
        let m = br.matches.iter().find(|m| m.status=="pending" && m.player_a.is_some() && m.player_b.is_some()).unwrap();
        if m.bracket=="grand" {
            if matches::set_first_ban(&c,m.id,m.player_a.unwrap()).is_err(){return;}
            let st=matches::state(&c,m.id).unwrap();
            assert!(!matches!(st.phase,Phase::Finished{..}) || st.match_info.status=="finished",
                "phase={:?}, stored status={}, winner={:?}",st.phase,st.match_info.status,st.match_info.winner_id);
            return;
        }
        play_out(&c,p,m.id,m.player_a.unwrap());
    }
    panic!("no grand final");
}


#[test]
fn p01_reordering_two_nm_maps_changes_positions() {
    let c=db();
    let p=pool_with_tb(&c);
    pools::reorder(&c,p,&[1,0,2,3,4]).unwrap();
    let actual=pools::get(&c,p).unwrap().slots.iter().filter_map(|s|s.beatmap_id).collect::<Vec<_>>();
    assert_eq!(actual,vec![2,1,3,4,5]);
}

#[test]
fn p02_played_pool_is_versioned_and_preserved() {
    let mut c=db();
    let t=finished_tournament(&mut c);
    let m=tournaments::bracket_of(&c,t).unwrap().matches.remove(0);
    let p=m.pool_id.unwrap();
    let target=pools::writable(&c,p).unwrap();
    // Те же операции, что и set_slot_beatmap в commands/pools.rs.
    let sid=pools::get(&c,target).unwrap().slots[2].id;
    pools::set_slot_beatmap(&c,sid,Some(1)).unwrap();
    let row=matches::state(&c,m.id).unwrap().rows.remove(2);
    assert_eq!((target==p, row.beatmap.map(|b|b.beatmap_id)),(false,Some(3)));
}

#[test]
fn p03_pool_deletion_preserves_played_mod_breakdown() {
    let mut c=db();
    let t=finished_tournament(&mut c);
    let m=tournaments::bracket_of(&c,t).unwrap().matches.remove(0);
    let a=m.player_a.unwrap();
    assert_eq!(players::stats(&c,a).unwrap().best_mod.as_deref(),Some("HD"));
    let _=pools::delete(&c,m.pool_id.unwrap());
    assert_eq!(players::stats(&c,a).unwrap().best_mod.as_deref(),Some("HD"));
}

#[test]
fn p04_reroll_cannot_undo_a_new_strict_exclusion() {
    let c=db();
    tagged(&c,1,"mapper",170.0,&["NM"]);
    let tpl=templates::create(&c,"tmpl").unwrap();
    templates::set_slots(&c,tpl.id,&[slot_in("NM",1,None)]).unwrap();
    let p=generate::generate(&c,tpl.id,"One",None).unwrap().pool;
    assert_eq!(p.slots[0].beatmap_id,Some(1));
    exclusions::add(&c,Owner::Pool(p.id),&ExclusionTarget::Beatmaps{ids:vec![1]},true).unwrap();
    let after=generate::reroll(&c,p.id,false).unwrap();
    assert_eq!(after.pool.slots[0].beatmap_id,None);
}

#[test]
fn p05_same_mod_different_template_sources() {
    let c=db();
    tagged(&c,1,"mapper1",170.0,&["NM"]);
    tagged(&c,2,"mapper2",175.0,&["NM"]);
    let only1=collection_of(&c,"C1",&[1]);
    let only2=collection_of(&c,"C2",&[2]);
    let tpl=templates::create(&c,"two sources").unwrap();
    templates::set_slots(&c,tpl.id,&[slot_in("NM",1,Some(only1)),slot_in("NM",1,Some(only2))]).unwrap();
    let p=generate::generate(&c,tpl.id,"Two",None).unwrap().pool;
    let ids: Vec<_>=p.slots.iter().map(|s|s.beatmap_id).collect();
    assert_eq!(ids,vec![Some(1),Some(2)]);
}

#[test]
fn p06_json_import_labels_number_each_mod_separately() {
    let c=db();
    let file=pools::parse_import(r#"{"name":"JSON","slots":[{"mod":"NM"},{"mod":"HD"},{"mod":"NM"},{"mod":"TB"}]}"#).unwrap();
    let p=pools::import_pool(&c,&file).unwrap();
    let labels:Vec<_>=pools::get(&c,p).unwrap().slots.into_iter().map(|s|s.slot_label).collect();
    assert_eq!(labels,vec!["NM1","HD1","NM2","TB"]);
}

#[test]
fn p07_reject_duplicate_labels_and_multiple_tb_in_json() {
    let c=db();
    let input=r#"{"name":"Two TB","slots":[{"mod":"TB"},{"mod":"NM"},{"mod":"TB"}]}"#;
    let Ok(file)=pools::parse_import(input) else {return;};
    let Ok(id)=pools::import_pool(&c,&file) else {return;};
    let slots=pools::get(&c,id).unwrap().slots;
    let labels:Vec<_>=slots.iter().map(|s|s.slot_label.as_str()).collect();
    assert_eq!(labels,vec!["NM1","TB"]);
}

#[test]
fn p08_no_repeats_until_pool_cycle_exhausted() {
    let mut c=db();
    let t=seeded_tournament(&mut c,&["A","B","C","D"]);
    let one=pool_with_tb(&c);
    let two=pool_with_tb(&c);
    tournaments::set_pools(&c,t,&[one,two]).unwrap();
    assert!(tournaments::get(&c,t).unwrap().no_repeat_pool);
    tournaments::confirm(&c,t).unwrap();
    let br=tournaments::bracket_of(&c,t).unwrap();
    let first=&br.matches[0];
    let second=&br.matches[1];
    play_out(&c,one,first.id,first.player_a.unwrap());
    matches::set_first_ban(&c,second.id,second.player_a.unwrap()).unwrap();
    assert_ne!(matches::get(&c,first.id).unwrap().pool_id,matches::get(&c,second.id).unwrap().pool_id);
}

#[test]
fn p09_pool_with_missing_maps_cannot_be_marked_ready() {
    let c=db();
    let p=pools::create(&c,"Empty", None).unwrap();
    pools::add_slot(&c,p,"NM").unwrap();
    let _=pools::set_status(&c,p,"ready");
    assert_ne!(pools::get(&c,p).unwrap().status,"ready");
}

#[test]
fn h01_round_trip_keeps_rules_and_switches() {
    let mut c=db();
    let (t,p,mid,a,_) = single(&mut c);
    tournaments::set_rules(&c,t,&ByRound::new(3),&ByRound::new(0),"higherSeed",false).unwrap();
    tournaments::set_round_rule(&c,t,"upper:1",Some(2),Some(1)).unwrap();
    play_out(&c,p,mid,a);
    let json=history::export_tournament(&c,t).unwrap();
    let other=history::import_tournament(&c,&json).unwrap();
    let copy=tournaments::get(&c,other).unwrap();
    assert_eq!((copy.target_score.default,copy.target_score.own("upper",1),copy.bans_per_round.default,copy.no_repeat_pool),
        (3, Some(2), 0, false));
}

#[test]
fn h02_round_trip_keeps_spectator_payment() {
    let mut c=db();
    let (t,p,mid,a,_) = single(&mut c);
    let mut cfg=places(1000);
    cfg.addons.spectator=Some(200);
    money::set_config(&c,t,&cfg,true).unwrap();
    play_out(&c,p,mid,a);
    money::set_best_match(&c,t,Some(mid)).unwrap();
    let paid = |tid| money::state(&c,tid).unwrap().unwrap().rows.iter().map(|r|r.spectator).sum::<i64>();
    assert_eq!(paid(t),200);
    let json=history::export_tournament(&c,t).unwrap();
    let other=history::import_tournament(&c,&json).unwrap();
    assert_eq!(paid(other),paid(t));
}

#[test]
fn h03_empty_object_is_not_a_finished_tournament() {
    let c=db();
    assert!(history::import_tournament(&c,"{}").is_err(),"import accepted empty JSON object");
}

#[test]
fn h04_draft_not_counted_as_played() {
    let c=db();
    let t=tournaments::create(&c,"Draft",4,1).unwrap();
    let a=players::create(&c,"Alpha",None,None).unwrap();
    tournaments::add_player(&c,t,a,false).unwrap();
    assert_eq!(players::stats(&c,a).unwrap().tournaments,0);
}

#[test]
fn h05_reset_match_cannot_count_voided_lobby_in_stats() {
    let mut c=db();
    let (_,p,mid,a,_)=single(&mut c);
    players::update(&c,a,"Alpha",Some(123),"#123456",None).unwrap();
    record_game(&c,mid);
    play_out(&c,p,mid,a);
    assert_eq!(players::stats(&c,a).unwrap().lobby_maps,1);
    matches::reset(&c,mid,true).unwrap();
    assert_eq!(matches::get(&c,mid).unwrap().lobby_id,None);
    assert_eq!(players::stats(&c,a).unwrap().lobby_maps,0);
}

#[test]
fn f01_selecting_best_match_after_finish_balances_jackpot() {
    let mut c=db();
    let t=seeded_tournament(&mut c,&["A","B"]);
    let p=pool_with_tb(&c);
    tournaments::set_pools(&c,t,&[p]).unwrap();
    let mut cfg=places(1000);
    cfg.addons.jackpot=true;
    cfg.addons.spectator=Some(200);
    money::set_config(&c,t,&cfg,false).unwrap();
    tournaments::confirm(&c,t).unwrap();
    let m=tournaments::bracket_of(&c,t).unwrap().matches.remove(0);
    play_out(&c,p,m.id,m.player_a.unwrap());
    assert_eq!(money::jackpot(&c),200);
    money::set_best_match(&c,t,Some(m.id)).unwrap();
    let view=money::state(&c,t).unwrap().unwrap();
    let paid:i64=view.rows.iter().map(|r|r.total).sum();
    assert_eq!((paid,money::jackpot(&c),paid+money::jackpot(&c)),(1000,0,1000));
}

#[test]
fn f02_loser_of_first_lower_round_is_fourth_not_second() {
    let mut c=db();
    let t=tournament(&mut c,&["A","B","C","D"]);
    let p=pool_with_tb(&c);
    tournaments::set_pools(&c,t,&[p]).unwrap();
    let br=tournaments::bracket_of(&c,t).unwrap();
    for m in &br.matches[..2] {play_out(&c,p,m.id,m.player_a.unwrap());}
    let lower=tournaments::bracket_of(&c,t).unwrap().matches.into_iter().find(|m|m.bracket=="lower"&&m.round==1).unwrap();
    play_out(&c,p,lower.id,lower.player_a.unwrap());
    let view=money::view(&c,t,&places(1000)).unwrap();
    let row=view.rows.iter().find(|r|r.player_id==lower.player_b.unwrap()).unwrap();
    assert_eq!(row.place,Some(4));
}

#[test]
fn f03_invalid_fund_after_start_is_not_persisted() {
    let mut c=db();
    let (t,_,_,_,_)=single(&mut c);
    let mut bad=places(1000);
    bad.engine=PrizeEngineCfg::places(vec![40,60]);
    assert!(!money::view(&c,t,&bad).unwrap().problems.is_empty());
    let _=money::set_config(&c,t,&bad,true);
    assert!(money::ensure_startable(&c,t).is_ok(),"invalid 40/60 config was persisted");
}

#[test]
fn f04_underdog_budget_is_not_silently_exceeded() {
    let mut c=db();
    let t=seeded_tournament(&mut c,&["A","B","C","D"]);
    let p=pool_with_tb(&c);
    tournaments::set_pools(&c,t,&[p]).unwrap();
    let mut cfg=places(10000);
    cfg.engine=PrizeEngineCfg::matches(200,50);
    cfg.addons.underdog=true;
    money::set_config(&c,t,&cfg,false).unwrap();
    tournaments::confirm(&c,t).unwrap();
    for _ in 0..6 {
        let br=tournaments::bracket_of(&c,t).unwrap();
        let m=br.matches.iter().find(|m|m.status=="pending" && m.player_a.is_some()&&m.player_b.is_some()).unwrap();
        // Раздача в порядке создания. Бо́льший id = более слабый сид.
        play_out(&c,p,m.id,m.player_a.unwrap().max(m.player_b.unwrap()));
    }
    let view=money::state(&c,t).unwrap().unwrap();
    assert!(view.finished);
    assert!(view.remainder>=0 || view.spread.is_some(),
        "fund={}, paid={}, remainder={}, spread={:?}",view.fund_effective,view.rows.iter().map(|r|r.total).sum::<i64>(),view.remainder,view.spread);
}

#[test]
fn f05_undo_final_technical_win_reverts_jackpot() {
    let mut c=db();
    let (t,_,mid,a,_)=single(&mut c);
    let mut cfg=places(1000);
    cfg.addons.jackpot=true;
    cfg.addons.spectator=Some(200);
    money::set_config(&c,t,&cfg,true).unwrap();
    matches::walkover(&c,mid,a,true).unwrap();
    assert_eq!(money::jackpot(&c),200);
    tournaments::undo_last_edit(&c,t).unwrap();
    assert_eq!(tournaments::status_of(&c,t).unwrap(),"running");
    assert_eq!(money::jackpot(&c),0);
}

#[test]
fn control_normal_brackets_finish_with_unique_placements_2_to_32() {
    for n in 2..=32 {
        let mut c=db();
        let names:Vec<_>=(1..=n).map(|i|format!("P{i}")).collect();
        let refs:Vec<_>=names.iter().map(|s|s.as_str()).collect();
        let t=tournament(&mut c,&refs);
        let p=pool_with_tb(&c);
        tournaments::set_pools(&c,t,&[p]).unwrap();
        tournaments::set_rules(&c,t,&ByRound::new(1),&ByRound::new(0),"random",true).unwrap();
        let mut played=0;
        loop {
            let ready:i64=c.query_row(
                "SELECT COUNT(*) FROM matches WHERE status='pending' AND player_a IS NOT NULL AND player_b IS NOT NULL",
                [],|r|r.get(0)).unwrap();
            if ready==0 {break;}
            let (mid,a,b):(i64,i64,i64)=c.query_row(
                "SELECT id,player_a,player_b FROM matches WHERE status='pending' AND player_a IS NOT NULL AND player_b IS NOT NULL ORDER BY id DESC LIMIT 1",
                [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
            assert_ne!(a,b,"n={n}");
            play_out(&c,p,mid,if played%2==0 {a} else {b});
            played+=1;
            assert!(played<=2*n,"n={n}");
        }
        let br=tournaments::bracket_of(&c,t).unwrap();
        assert_eq!(br.tournament.status,"finished","n={n}");
        assert_eq!(played,if n==2 {1} else {2*n-2},"n={n}");
        let places:Vec<_>=br.standings.iter().map(|r|r.placement).collect();
        assert_eq!(places,(1..=n as i64).collect::<Vec<_>>(),"n={n}");
        assert_eq!(br.standings[0].match_losses<=1,true);
        for row in &br.standings[2..] {assert_eq!(row.match_losses,2,"n={n}");}
    }
}


fn finish_ready(c: &Connection, tid: i64, pool: i64) -> usize {
    let mut count = 0;
    while let Some(m) = tournaments::bracket_of(c, tid).unwrap().matches.into_iter()
        .find(|m| m.status == "pending" && m.player_a.is_some() && m.player_b.is_some()) {
        matches::start(c, m.id).unwrap();
        play_out(c, pool, m.id, if count % 3 == 0 {m.player_a} else {m.player_b}.unwrap());
        crate::db::lifecycle::bracket(c, tid).unwrap();
        count += 1;
        assert!(count < 65);
    }
    assert_eq!(tournaments::status_of(c, tid).unwrap(), "finished", "tid={tid}");
    count
}

#[test]
fn emergency_change_undo_and_replay_after_finish_2_to_32() {
    let mut played = 0;
    for n in 2..=32 {
        let mut c = db();
        let names: Vec<_> = (1..=n).map(|i| format!("Player{i}")).collect();
        let refs: Vec<_> = names.iter().map(String::as_str).collect();
        let tid = seeded_tournament(&mut c, &refs);
        let pool = pool_with_tb(&c);
        tournaments::set_pools(&c, tid, &[pool]).unwrap();
        tournaments::set_rules(&c, tid, &ByRound::new(1), &ByRound::new(0), "higherSeed", true).unwrap();
        let mut cfg = places(1000);
        cfg.addons.jackpot = true;
        cfg.addons.spectator = Some(200);
        money::set_config(&c, tid, &cfg, false).unwrap();
        tournaments::confirm(&c, tid).unwrap();
        let first = tournaments::bracket_of(&c, tid).unwrap().matches.into_iter()
            .find(|m| m.player_a.is_some() && m.player_b.is_some()).unwrap();
        played += finish_ready(&c, tid, pool);
        let br = tournaments::bracket_of(&c, tid).unwrap();
        let last = br.matches.iter().find(|m| m.next_win_slot.is_none()).unwrap();
        record_game(&c, last.id);
        money::set_best_match(&c, tid, Some(last.id)).unwrap();
        let snapshot = tournaments::snapshot(&c, tid).unwrap();
        let a = first.player_a.unwrap();
        let b = first.player_b.unwrap();
        let change = || matches::set_manual_result(&c, first.id, b, 0, 1, true);
        assert_eq!(matches::get(&c, first.id).unwrap().winner_id, Some(a));
        matches::set_manual_result(&c, first.id, a, 1, 0, true).unwrap();
        assert_eq!(lobby_counts(&c), (1,1));
        assert_eq!(tournaments::status_of(&c, tid).unwrap(), "finished");
        tournaments::undo_last_edit(&c, tid).unwrap();
        assert_eq!(tournaments::snapshot(&c, tid).unwrap(), snapshot, "same winner n={n}");
        change().unwrap_or_else(|e| panic!("n={n}, change: {e}"));
        if n > 2 {
            assert_eq!(lobby_counts(&c), (0,0));
            assert_eq!(tournaments::status_of(&c, tid).unwrap(), "running");
            assert!(tournaments::get(&c, tid).unwrap().players.iter().all(|p| p.placement.is_none()));
        }
        tournaments::undo_last_edit(&c, tid).unwrap();
        assert_eq!(lobby_counts(&c), (1,1));
        assert_eq!(tournaments::snapshot(&c, tid).unwrap(), snapshot, "different winner n={n}");
        change().unwrap();
        played += finish_ready(&c, tid, pool);
        let br = tournaments::bracket_of(&c, tid).unwrap();
        let last = br.matches.iter().find(|m| m.next_win_slot.is_none()).unwrap();
        assert_eq!(Some(br.standings[0].player_id), last.winner_id);
        assert_eq!(br.standings.iter().map(|r|r.placement).collect::<Vec<_>>(),
                   (1..=n).collect::<Vec<_>>(), "n={n}");
        let totals:i64 = c.query_row("SELECT SUM(amount) FROM prize_ledger WHERE tournament_id=?1", [tid], |r|r.get(0)).unwrap();
        assert_eq!(totals, 1000, "n={n}");
        assert_eq!(money::jackpot(&c), if n == 2 {0} else {200});
    }
    eprintln!("Completed matches including replays: {played}");
}

#[test]
fn spent_jackpot_cannot_be_paid_twice_and_retry_after_return_is_idempotent() {
    let mut c = db();
    let t = seeded_tournament(&mut c, &["A", "B"]);
    let p = pool_with_tb(&c);
    let mut cfg = places(1000);
    cfg.addons.jackpot = true;
    cfg.addons.spectator = Some(200);
    tournaments::set_pools(&c,t,&[p]).unwrap();
    money::set_config(&c, t, &cfg, false).unwrap();
    tournaments::confirm(&c,t).unwrap();
    finish_ready(&c,t,p);
    let m = tournaments::bracket_of(&c,t).unwrap().matches.remove(0);
    let t2 = seeded_tournament(&mut c,&["C","D"]);
    money::set_config(&c,t2,&cfg,false).unwrap();
    tournaments::confirm(&c,t2).unwrap();
    assert_eq!(money::jackpot(&c),0);
    assert_eq!(tournaments::get(&c,t2).unwrap().prize.unwrap().jackpot_in,200);
    let before = tournaments::snapshot(&c,t).unwrap();
    assert!(money::set_best_match(&c,t,Some(m.id)).is_err());
    assert!(matches::reset(&c,m.id,true).is_err());
    assert_eq!(tournaments::snapshot(&c,t).unwrap(),before);
    tournaments::reopen(&c,t2).unwrap();
    assert_eq!(money::jackpot(&c),200);
    for _ in 0..3 {
        money::set_best_match(&c,t,Some(m.id)).unwrap();
        assert_eq!(money::jackpot(&c),0);
    }
    tournaments::undo_last_edit(&c,t).unwrap();
    assert_eq!(money::jackpot(&c),200);
    let copy = history::import_tournament(&c,&history::export_tournament(&c,t).unwrap()).unwrap();
    assert!(money::set_best_match(&c,copy,Some(m.id)).is_err());
    assert!(tournaments::set_player_color(&c,copy,m.player_a.unwrap(),"#cccccc").is_err());
    assert_eq!(money::jackpot(&c),200);
}

#[test]
fn library_at_10k_and_50k() {
    use std::time::Instant;
    let mut c = db();
    let tpl = templates::create(&c,"12 NM").unwrap();
    templates::set_slots(&c,tpl.id,&[slot_in("NM",12,None)]).unwrap();
    let mut previous = 0;
    for total in [10_000,50_000] {
        let start = Instant::now();
        let tx = c.transaction().unwrap();
        for id in previous+1..=total {
            let mut m = map(id, "Artist", &format!("Map {}",(id-1)/2),5.0);
            m.beatmapset_id = Some((id+1)/2);
            beatmaps::upsert(&tx,&m).unwrap();
        }
        tx.commit().unwrap();
        let inserted = start.elapsed();
        let now = Instant::now();
        let f = LibraryFilter {mods:vec!["NM".into()], ..Default::default()};
        let page = beatmaps::list(&c,&f,0,50).unwrap();
        assert_eq!(page.total,total/2);
        assert_eq!(page.items.len(),50);
        let listed = now.elapsed();
        let now = Instant::now();
        let pool = generate::generate(&c,tpl.id,"Load",None).unwrap().pool;
        assert_eq!(pool.slots.iter().filter(|s|s.beatmap_id.is_some()).count(),12);
        eprintln!("{total} maps, insert delta {inserted:?}, page {listed:?}, generation {:?}",now.elapsed());
        previous=total;
    }
}

#[test]
fn deciding_map_can_finish_and_reopen_with_spectator_bank() {
    let mut c = db();
    let (t, _, mid, a, b) = single(&mut c);
    let mut cfg = places(10_001);
    cfg.engine = PrizeEngineCfg::maps();
    cfg.addons.spectator = Some(201);
    cfg.addons.jackpot = true;
    money::set_config(&c, t, &cfg, true).unwrap();
    let preview = money::state(&c, t).unwrap().unwrap();
    matches::set_first_ban(&c, mid, a).unwrap();
    matches::ban(&c, mid, "NM1").unwrap();
    let second_turn = matches::state(&c, mid).unwrap();
    assert!(matches!(second_turn.phase, Phase::Ban {actor, done:1, total:2} if actor == b));
    matches::ban(&c, mid, "NM2").unwrap();
    matches::undo(&c, mid).unwrap();
    assert_eq!(matches::actions(&c, mid).unwrap().len(), 1);
    matches::ban(&c, mid, "NM2").unwrap();
    for (slot, winner) in [("HD1", a), ("HD2", b), ("TB", a)] {
        matches::pick(&c, mid, slot).unwrap();
        let response = serde_json::to_value(matches::state(&c, mid).unwrap()).unwrap();
        assert_eq!(response["phase"], serde_json::json!({"kind":"result", "slotLabel":slot}));
        matches::result(&c, mid, winner).unwrap();
    }
    assert!(preview.spread.unwrap().max <= cfg.fund);
    let check = |bank| {
        let view = money::state(&c, t).unwrap().unwrap();
        assert!(view.finished);
        assert_eq!(view.rows.iter().map(|r| r.spectator).sum::<i64>(), bank);
        assert_eq!(view.rows.iter().map(|r| r.total).sum::<i64>() + money::jackpot(&c), cfg.fund);
        let ledger: i64 = c.query_row(
            "SELECT COALESCE(SUM(amount), 0) FROM prize_ledger WHERE tournament_id = ?1",
            [t], |row| row.get(0),
        ).unwrap();
        assert_eq!(ledger, cfg.fund);
    };
    check(0);
    money::set_best_match(&c, t, Some(mid)).unwrap();
    check(201);
    money::set_best_match(&c, t, None).unwrap();
    check(0);
    money::set_best_match(&c, t, Some(mid)).unwrap();
    matches::undo(&c, mid).unwrap();
    assert_eq!(money::jackpot(&c), 0);
    assert!(money::state(&c, t).unwrap().unwrap().best_match.is_none());
    matches::result(&c, mid, b).unwrap();
    check(0);
}

#[test]
fn manual_match_counts_towards_pool_rotation_even_without_first_ban() {
    let mut c = db();
    let t = tournament(&mut c, &["A", "B", "C", "D"]);
    let pools = [pool_with_tb(&c), pool_with_tb(&c), pool_with_tb(&c)];
    tournaments::set_pools(&c, t, &pools).unwrap();
    let mut issued = Vec::new();
    for turn in 0..6 {
        let m = tournaments::bracket_of(&c, t).unwrap().matches.into_iter()
            .rev().find(|m| m.status == "pending" && m.player_a.is_some() && m.player_b.is_some()).unwrap();
        if turn == 0 {
            matches::set_pool(&c, m.id, Some(pools[0])).unwrap();
        } else {
            matches::start(&c, m.id).unwrap();
        }
        matches::set_manual_result(&c, m.id, m.player_a.unwrap(), 2, 1, true).unwrap();
        issued.push(matches::get(&c, m.id).unwrap().pool_id.unwrap());
    }
    for window in issued.windows(pools.len()) {
        assert!(pools.iter().all(|p| window.contains(p)), "{issued:?}");
    }
}

#[test]
fn seeded_replacement_preserves_seed_and_can_start() {
    let mut c = db();
    let t = seeded_tournament(&mut c, &["A", "B", "C", "D"]);
    let m = tournaments::bracket_of(&c, t).unwrap().matches.remove(0);
    let new = players::create(&c, "E", None, None).unwrap();
    matches::replace_player(&c, m.id, "a", new, false).unwrap();
    tournaments::confirm(&c, t).unwrap();
    let after = tournaments::get(&c, t).unwrap();
    assert_eq!(after.players.len(), 4);
    assert!(!after.players.iter().any(|p| Some(p.player_id) == m.player_a));
    assert_eq!(after.players[0].player_id, new);
}

#[test]
fn invalid_replacement_does_not_leave_a_phantom_player() {
    let mut c = db();
    let t = tournament(&mut c, &["A", "B", "C", "D"]);
    let m = tournaments::bracket_of(&c, t).unwrap().matches.into_iter()
        .find(|m| m.player_a.is_none()).unwrap();
    let new = players::create(&c, "E", None, None).unwrap();
    let before = tournaments::snapshot(&c, t).unwrap();
    assert!(matches::replace_player(&c, m.id, "a", new, true).is_err());
    assert_eq!(tournaments::snapshot(&c, t).unwrap(), before);
}

#[test]
fn lobby_bindings_follow_pause_resume_and_result_undo() {
    let mut c = db();
    let (t, pool, mid, a, _) = single(&mut c);
    air::set_lobby(&c, mid, Some(101)).unwrap();
    assert_eq!(air::active_lobbies(&c).unwrap(), [(mid, 101)]);
    tournaments::stop(&c, t).unwrap();
    assert_eq!(air::binding(&c, mid).unwrap(), None);
    assert!(air::active_lobbies(&c).unwrap().is_empty());
    assert!(air::set_lobby(&c, mid, Some(102)).is_err());
    tournaments::resume(&c, t).unwrap();
    assert_eq!(air::binding(&c, mid).unwrap(), Some(101));
    play_out(&c, pool, mid, a);
    assert!(air::active_lobbies(&c).unwrap().is_empty());
    assert!(air::set_lobby(&c, mid, Some(102)).is_err());
    matches::undo(&c, mid).unwrap();
    assert_eq!(air::active_lobbies(&c).unwrap(), [(mid, 101)]);
    matches::reset(&c, mid, true).unwrap();
    assert_eq!(air::binding(&c, mid).unwrap(), None);
    tournaments::undo_last_edit(&c, t).unwrap();
    assert_eq!(air::binding(&c, mid).unwrap(), Some(101));
}

#[test]
fn import_v10_freezes_played_maps_before_library_changes() {
    let dir = Temp::new();
    let path = dir.0.join("active.sqlite");
    let old = dir.0.join("old.sqlite");
    {
        let c = Connection::open(&old).unwrap();
        for v in 1..=10 {
            // В старом выпуске миграции 9 и 10 были одноразовыми.
            let sql = if v >= 9 {
                migration(v).replace("IF NOT EXISTS ", "")
            } else {
                migration(v).to_string()
            };
            c.execute_batch(&sql).unwrap();
        }
        c.pragma_update(None, "user_version", 10).unwrap();
        beatmaps::upsert(&c, &map(42, "Artist", "Original", 6.1)).unwrap();
        c.execute_batch(
            "INSERT INTO pools(id, name, created_at) VALUES(1,'Pool','2026-01-01');
             INSERT INTO pool_slots(pool_id,slot_label,mod,beatmap_id) VALUES(1,'NM1','NM',42);
             INSERT INTO tournaments(id,name,status,bracket_size,created_at)
                 VALUES(1,'History','finished',2,'2026-01-01');
             INSERT INTO matches(id,tournament_id,bracket,round,slot_in_bracket,status,pool_id)
                 VALUES(1,1,'upper',1,0,'finished',1);"
        ).unwrap();
    }
    let db = Db::open(&path).unwrap();
    let data = base64_for_test(&std::fs::read(old).unwrap());
    history::import_database(&db, &path, &data).unwrap();
    db.with(|c| {
        assert_eq!(crate::db::schema_version(c)?, crate::db::TARGET_VERSION);
        beatmaps::upsert(c, &map(42, "Artist", "New", 3.0))?;
        beatmaps::delete(c, &[42])?;
        let state = matches::state(c, 1)?;
        let map = state.rows[0].beatmap.as_ref().unwrap();
        assert_eq!((map.beatmap_id, map.title.as_str()), (42, "Original"));
        Ok(())
    }).unwrap();
}

#[test]
fn one_lobby_per_open_match_including_paused_tournaments() {
    let mut c = db();
    let (t, _, first, _, _) = single(&mut c);
    let second_t = tournament(&mut c, &["Delta", "Gamma"]);
    let second = tournaments::bracket_of(&c, second_t).unwrap().matches[0].id;
    air::set_lobby(&c, first, Some(100)).unwrap();
    air::set_lobby(&c, second, Some(101)).unwrap();
    for _ in 0..2 {
        assert!(air::set_lobby(&c, second, Some(100)).is_err());
        assert_eq!(air::binding(&c, second).unwrap(), Some(101));
        if tournaments::status_of(&c, t).unwrap() == "running" {
            tournaments::stop(&c, t).unwrap();
        }
    }
    tournaments::resume(&c, t).unwrap();
    air::set_lobby(&c, first, None).unwrap();
    air::set_lobby(&c, second, Some(100)).unwrap();
    assert_eq!(air::active_lobbies(&c).unwrap(), [(second, 100)]);
}

#[test]
fn repeated_lobby_game_adds_missing_scores_only_to_original_match() {
    let mut c = db();
    let t = tournament(&mut c, &["A", "B", "C", "D"]);
    let matches = tournaments::bracket_of(&c, t).unwrap().matches;
    let (one, two) = (matches[0].id, matches[1].id);
    record_game(&c, one);
    let mut game = air::LobbyGameSave {
        game_id: 1234, beatmap_id: Some(42), beatmapset_id: None, title: None,
        start_time: None, end_time: None, total_length: None, mods: vec![],
        scores: vec![air::LobbyScoreSave {
            osu_user_id: Some(456), total_score: 700, accuracy: None, max_combo: None,
            passed: true, rank: None, mods: vec![], great: None, ok: None, meh: None, miss: None,
        }],
    };
    air::save_lobby_game(&c, two, &game).unwrap();
    assert_eq!(lobby_counts(&c), (1,1));
    game.scores.push(air::LobbyScoreSave { osu_user_id: None, ..game.scores[0].clone() });
    for _ in 0..3 {
        air::save_lobby_game(&c, one, &game).unwrap();
        assert_eq!(lobby_counts(&c), (1,2));
    }
}
