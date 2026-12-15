-- Участники и ссылки на карты могут меняться в библиотеке. Снимок матча
-- намеренно не зависит от внешнего ключа на карту или её текущей версии.
CREATE TABLE match_slots (
    match_id INTEGER NOT NULL REFERENCES matches(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    slot_label TEXT NOT NULL,
    mod TEXT NOT NULL,
    beatmap_id INTEGER,
    beatmap_json TEXT,
    star_rating_with_mods REAL,
    PRIMARY KEY (match_id, position)
);
CREATE INDEX ix_match_slots_label ON match_slots(match_id, slot_label);

ALTER TABLE matches ADD COLUMN pool_override INTEGER NOT NULL DEFAULT 0;
ALTER TABLE matches ADD COLUMN pool_order INTEGER;
UPDATE matches SET pool_order = id WHERE started_at IS NOT NULL OR status = 'finished';
UPDATE pools SET is_locked = 1 WHERE id IN (
    SELECT pool_id FROM matches WHERE status = 'finished'
       OR EXISTS (SELECT 1 FROM match_actions WHERE match_id = matches.id)
);
INSERT INTO match_slots(match_id, position, slot_label, mod, beatmap_id, star_rating_with_mods)
SELECT m.id, s.position, s.slot_label, s.mod, s.beatmap_id, s.star_rating_with_mods
  FROM matches m JOIN pool_slots s ON s.pool_id = m.pool_id
 WHERE m.status = 'finished' OR EXISTS (SELECT 1 FROM match_actions WHERE match_id = m.id);

-- Перенесённая история не участвует в движении денег на этом компьютере.
ALTER TABLE tournaments ADD COLUMN imported INTEGER NOT NULL DEFAULT 0;
CREATE TABLE prize_ledger (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    tournament_id INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('carry', 'roll', 'payout')),
    player_id INTEGER,
    amount INTEGER NOT NULL,
    at TEXT NOT NULL
);
CREATE INDEX ix_ledger_tournament ON prize_ledger(tournament_id, kind, player_id);
-- Начальные остатки v10 уже учтены в app_kv, повторно туда не пишем.
INSERT INTO prize_ledger(tournament_id, kind, amount, at)
SELECT id, 'carry', -json_extract(prize, '$.jackpotIn'), created_at FROM tournaments
 WHERE json_valid(prize) AND json_extract(prize, '$.jackpotIn') > 0;
INSERT INTO prize_ledger(tournament_id, kind, amount, at)
SELECT id, 'roll', json_extract(prize, '$.rolledOut'), COALESCE(finished_at, created_at)
  FROM tournaments WHERE json_valid(prize) AND json_extract(prize, '$.rolledOut') > 0;
