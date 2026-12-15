import { useEffect, useState } from 'react';
import { Button } from '@/components';
import type { EditImpact, Match, MatchState, TournamentPlayer } from '@/lib/types';
import * as ipc from '@/lib/ipc';
import s from './Editor.module.css';

export type Correction =
  | { kind: 'reset' }
  | { kind: 'walkover'; winner: TournamentPlayer }
  | { kind: 'score'; winner: TournamentPlayer };

interface Props {
  m: Match;
  players: TournamentPlayer[];
  title: string;
  ask: Correction;
  cancel: () => void;
  confirm: (submit: () => Promise<MatchState>) => void;
}

/** Обе точки входа запрашивают последствия до отправки аварийной команды. */
export function MatchCorrection({ m, players, title, ask, cancel, confirm }: Props) {
  const [impact, setImpact] = useState<EditImpact | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [scoreA, setScoreA] = useState(String(m.scoreA + m.bonusA));
  const [scoreB, setScoreB] = useState(String(m.scoreB + m.bonusB));
  const cascade = ask.kind === 'reset' || (m.winnerId !== null && ask.winner.playerId !== m.winnerId);

  useEffect(() => {
    if (!cascade) return;
    let alive = true;
    void ipc.matchImpact(m.id).then(
      (got) => { if (alive) setImpact(got); },
      (e: unknown) => { if (alive) setError(String(e)); },
    );
    return () => { alive = false; };
  }, [cascade, m.id]);

  const name = (id: number | null) => players.find((p) => p.playerId === id)?.nickname;
  const valid = ask.kind !== 'score' || [scoreA, scoreB].every((v) => /^\d{1,2}$/.test(v));
  const ready = valid && (!cascade || impact !== null);
  function submit() {
    if (!ready) return;
    switch (ask.kind) {
      case 'reset':
        confirm(() => ipc.resetMatch(m.id, true));
        break;
      case 'walkover':
        confirm(() => ipc.setMatchWalkover(m.id, ask.winner.playerId, true));
        break;
      case 'score':
        confirm(() => ipc.setMatchManualResult(m.id, ask.winner.playerId, Number(scoreA), Number(scoreB), true));
        break;
    }
  }

  return (
    <div className={s.shade} onMouseDown={cancel}>
      <div className={s.dialog} role="dialog" aria-modal="true" aria-label="Аварийная правка"
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => { if (e.key === 'Escape') cancel(); }}>
        <div className={s.dialogTitle}>Аварийная правка · {title}</div>
        <div className={s.impact}>
          <div className={s.impactRow}>
            {ask.kind === 'score'
              ? 'Итоговый счёт заменит журнал карт, банов и пиков. Укажи счёт с учётом преимущества сетки.'
              : ask.kind === 'reset'
                ? 'Матч вернётся в ожидание. Журнал и статистика лобби будут сброшены.'
                : 'Техническая победа заменит журнал матча. Карты и статистика лобби учитываться не будут.'}
          </div>
          {cascade && impact === null ? (
            <div className={s.impactRow}>{error ?? 'Считаю последствия…'}</div>
          ) : null}
          {impact !== null && (
            <>
              {impact.matches.length > 0 && (
                <div className={s.impactRow}>Сбросятся зависимые матчи — {impact.matches.join(' · ')}.</div>
              )}
              {ask.kind === 'reset' && impact.returns.map((line) => (
                <div key={line} className={s.impactRow}>{line}</div>
              ))}
              {impact.players.length > 0 && (
                <div className={s.impactRow}>Пересчитается статистика — {impact.players.join(', ')}.</div>
              )}
              {impact.maps > 0 && (
                <div className={s.impactRow}>Из журнала будет удалено карт — {impact.maps}.</div>
              )}
              {impact.reopensTournament && (
                <div className={s.impactRow}>
                  {ask.kind === 'reset' || impact.matches.length > 0
                    ? 'Турнир снова откроется, итоговые места и выплаты будут отменены.'
                    : 'Итоговые места и выплаты будут пересчитаны.'}
                </div>
              )}
            </>
          )}
        </div>
        {ask.kind === 'score' && (
          <div className={s.score}>
            <label className={s.scoreSide}>
              <div className={s.sub}>{name(m.playerA)}</div>
              <input className={s.cell} type="number" min={m.bonusA} max={m.targetScore ?? 16}
                value={scoreA} onChange={(e) => setScoreA(e.target.value)} />
            </label>
            <label className={s.scoreSide}>
              <div className={s.sub}>{name(m.playerB)}</div>
              <input className={s.cell} type="number" min={m.bonusB} max={m.targetScore ?? 16}
                value={scoreB} onChange={(e) => setScoreB(e.target.value)} />
            </label>
          </div>
        )}
        <div className={s.dialogButtons}>
          <Button size="sm" onClick={cancel}>Отмена</Button>
          <Button size="sm" variant="danger" disabled={!ready} onClick={submit}>
            {ask.kind === 'reset' ? 'Сбросить матч' : `Засчитать победу · ${ask.winner.nickname}`}
          </Button>
        </div>
      </div>
    </div>
  );
}
