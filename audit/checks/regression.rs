// Дополнительные регрессионные тесты к 0488199. Подключаются из db/tests.rs
// в одноразовой копии исходников. Проверяется ожидаемое поведение.
mod audit {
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
        air::set_lobby(c, mid, Some(11)).unwrap();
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
        Db::open(&path).unwrap().with(|c| {c.execute_batch("PRAGMA user_version = 11")?;Ok(())}).unwrap();
        assert!(Db::open(&path).is_err(), "v10 binary opened v11 database for writing");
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
        if matches::set_manual_result(&c,mid,b,0,2,true).is_err() {return;}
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
        if matches::set_manual_result(&c,mid,b,0,2,true).is_err() {return;}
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
    fn m06_match_menu_sends_false_for_both_commands() {
        let mut c = db();
        let (_,_,mid,a,_) = single(&mut c);
        matches::set_first_ban(&c,mid,a).unwrap();
        let manual = matches::set_manual_result(&c,mid,a,2,0,false);
        let wo = matches::walkover(&c,mid,a,false);
        // Эти параметры передают пункты меню матча. Не снимать защиту Rust.
        assert!(manual.is_ok() && wo.is_ok(), "menu responses: {:?}, {:?}",manual.err(),wo.err());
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

}
