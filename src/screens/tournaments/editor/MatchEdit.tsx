import { useState } from 'react';
import { Menu, MenuItem, MenuSeparator } from '@/components';
import { MatchCorrection, type Correction } from './MatchCorrection';
import type { Match, Player, Pool, TournamentPlayer, TournamentStatus } from '@/lib/types';
import * as ipc from '@/lib/ipc';

interface Props {
  m: Match;
  players: TournamentPlayer[];
  /** Кого можно посадить вместо участника: замена работает вперёд. */
  outside: Player[];
  pools: Pool[];
  emergency: boolean;
  status: TournamentStatus;
  /** Название матча — то же, что подписано на сетке. */
  title: string;
  /** Зрительский банк включён: лучший матч отмечается здесь. */
  spectator: boolean;
  bestMatchId: number | null;
  onClose: () => void;
  run: (work: () => Promise<unknown>) => void;
}

/**
 * Меню правки матча. Состав зависит от состояния матча: у ждущего нечего
 * сносить, у сыгранного нечего начинать.
 */
export function MatchEdit({
  m,
  players,
  outside,
  pools,
  emergency,
  status,
  title,
  spectator,
  bestMatchId,
  onClose,
  run,
}: Props) {
  const [ask, setAsk] = useState<Correction | null>(null);
  const live = status === 'running' || status === 'stopped' || status === 'finished';
  const played = m.status === 'finished';
  const started = m.firstBanBy !== null || m.scoreA + m.scoreB > 0;
  const allowed = live && emergency && players.length === 2;
  const canReplace = (!live || emergency) && status !== 'finished';
  // Сколько кандидатов показываем в меню: на каждое место свой список,
  // и вдвое длиннее он в меню уже не читается.
  const seats = outside.slice(0, 4);
  const name = (id: number | null) =>
    players.find((p) => p.playerId === id)?.nickname ?? 'игрок';

  const locked = (key: string, label: string) => (
    <MenuItem key={key} disabled note="включи аварийную правку" onClick={() => undefined}>
      {label}
    </MenuItem>
  );

  if (ask !== null && allowed) {
    return (
      <MatchCorrection
        m={m}
        players={players}
        title={title}
        ask={ask}
        cancel={() => setAsk(null)}
        confirm={(submit) => {
          onClose();
          run(submit);
        }}
      />
    );
  }

  return (
    <Menu open onClose={onClose}>
      {/* Маппул матча правится и без аварийной правки — пока матч не начат. */}
      {!started && !played && status !== 'finished' ? (
        pools.map((p) => (
          <MenuItem
            key={p.id}
            {...(p.id === m.poolId ? { note: 'этот и играется' } : {})}
            onClick={() => {
              onClose();
              run(() => ipc.setMatchPool(m.id, p.id));
            }}
          >
            {p.id === m.poolId ? '✓ ' : ''}Маппул: {p.name}
          </MenuItem>
        ))
      ) : (
        <MenuItem disabled note="матч уже начали" onClick={() => undefined}>
          Сменить маппул
        </MenuItem>
      )}

      {spectator && played && !m.isWalkover ? (
        <>
          <MenuSeparator />
          <MenuItem
            note="зрительский банк: приз за лучший матч"
            onClick={() => {
              onClose();
              run(() =>
                ipc.setBestMatch(
                  m.tournamentId,
                  bestMatchId === m.id ? null : m.id,
                ),
              );
            }}
          >
            {bestMatchId === m.id ? '✓ ' : ''}Лучший матч вечера
          </MenuItem>
        </>
      ) : null}

      <MenuSeparator />

      {played ? (
        <>
          {players.map((p) =>
            allowed ? (
              <MenuItem
                key={`score-${p.playerId}`}
                note={m.winnerId === p.playerId ? 'изменить счёт' : 'сменить победителя'}
                onClick={() => setAsk({ kind: 'score', winner: p })}
              >
                Ручной счёт, победил {p.nickname}
              </MenuItem>
            ) : (
              locked(`score-${p.playerId}`, `Ручной счёт, победил ${p.nickname}`)
            ),
          )}
          <MenuSeparator />
          {allowed ? (
            <MenuItem
              danger
              note={m.isWalkover ? 'снять техпобеду' : 'матчи ниже по сетке сбросятся'}
              onClick={() => setAsk({ kind: 'reset' })}
            >
              {m.isWalkover ? 'Снять техническую победу' : 'Снести и переиграть'}
            </MenuItem>
          ) : (
            locked('reset', 'Снести и переиграть')
          )}
        </>
      ) : (
        <>
          {live && players.length === 2 && players.map((p) =>
            allowed ? (
              <MenuItem
                key={`wo-${p.playerId}`}
                note="карты в статистику не пойдут"
                onClick={() => setAsk({ kind: 'walkover', winner: p })}
              >
                Техническая победа: {p.nickname}
              </MenuItem>
            ) : (
              locked(`wo-${p.playerId}`, `Техническая победа: ${p.nickname}`)
            ),
          )}

          {allowed && started ? (
            <>
              <MenuSeparator />
              {players.map((p) => (
                <MenuItem
                  key={`manual-${p.playerId}`}
                  note="журнал банов и пиков будет заменён"
                  onClick={() => setAsk({ kind: 'score', winner: p })}
                >
                  Завершить с ручным счётом: {p.nickname}
                </MenuItem>
              ))}
              <MenuSeparator />
              <MenuItem danger note="журнал матча удалится" onClick={() => setAsk({ kind: 'reset' })}>
                Снести и переиграть
              </MenuItem>
            </>
          ) : null}

          {/* Посадить игрока вручную: только пока в матче не начали играть. */}
          {canReplace && !started ? (
            <>
              <MenuSeparator />
              {(['a', 'b'] as const).filter((slot) => (slot === 'a' ? m.playerA : m.playerB) !== null).flatMap((slot) =>
                seats.map((other) => (
                  <MenuItem
                    key={`seat-${slot}-${other.id}`}
                    note={`вместо ${name(slot === 'a' ? m.playerA : m.playerB)}`}
                    onClick={() => {
                      onClose();
                      run(() => ipc.replaceMatchPlayer(m.id, slot, other.id, emergency));
                    }}
                  >
                    Посадить {other.nickname}
                  </MenuItem>
                )),
              )}
              {/* Меню не резиновое: остальных сажаем из раздела «Участники»,
                  и об этом лучше сказать, чем молча оборвать список. */}
              {outside.length > seats.length ? (
                <MenuItem
                  disabled
                  note="остальные — в разделе «Участники»"
                  onClick={() => undefined}
                >
                  …и ещё {outside.length - seats.length}
                </MenuItem>
              ) : null}
            </>
          ) : null}
        </>
      )}
    </Menu>
  );
}
