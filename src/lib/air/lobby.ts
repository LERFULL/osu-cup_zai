import type { Match, MatchState } from '../types';
import type { LobbyGame, LobbyUpdate } from './types';

/** Принимаем номер или ссылку на матч, исключая номера карт и профилей. */
export function matchLobbyId(raw: string): number | null {
  const text = raw.trim();
  const digits = /^(?:(?:https?:\/\/)?osu\.ppy\.sh)?\/(?:community\/matches|matches|mp)\/(\d+)\/?(?:[?#].*)?$/i
    .exec(text)?.[1] ?? (/^\d+$/.test(text) ? text : null);
  const id = Number(digits);
  return Number.isSafeInteger(id) && id > 0 ? id : null;
}

type Binding = Pick<Match, 'id' | 'lobbyId'>;

export function belongsTo(m: Binding, lobby: LobbyUpdate | null): lobby is LobbyUpdate {
  return lobby !== null && m.id === lobby.matchId && m.lobbyId === lobby.roomId;
}

/** Событие может обогнать чтение снимка, а старая комната — ещё прислать ответ. */
export function latestLobby(
  m: Binding,
  previous: LobbyUpdate | null,
  incoming: LobbyUpdate | null,
): LobbyUpdate | null {
  const current = belongsTo(m, previous) ? previous : null;
  if (!belongsTo(m, incoming)) return current;
  return current === null || incoming.revision > current.revision ? incoming : current;
}

/** Пустой снимок означает, что опрос снят. Событие, пришедшее за время
 * запроса, при этом важнее запоздавшего пустого ответа. */
export function applySnapshot(
  m: Binding,
  before: LobbyUpdate | null,
  current: LobbyUpdate | null,
  snapshot: LobbyUpdate | null,
): LobbyUpdate | null {
  if (snapshot === null && current === before) return null;
  return latestLobby(m, current, snapshot);
}

/** Сцены прогресса и результата берут данные строго своей карты. */
export function gameFor(
  lobby: LobbyUpdate | null,
  m: MatchState,
  kind: 'playing' | 'played',
): LobbyGame | null {
  if (!belongsTo(m, lobby)) return null;
  if (kind === 'playing') {
    const id = m.rows.find((r) => r.state.kind === 'playing')?.beatmap?.beatmapId;
    if (id === undefined || lobby.error !== null) return null;
    return lobby.games.find((g) =>
      g.gameId === lobby.currentGameId && g.endTime === null && g.beatmapId === id,
    ) ?? null;
  }
  const result = m.actions.filter((a) => a.type === 'result').at(-1);
  if (!result) return null;
  const id = m.rows.find((r) => r.state.kind === 'played' && r.state.n === result.n)?.beatmap?.beatmapId;
  if (id === undefined) return null;
  return lobby.games.filter((g) =>
    g.beatmapId === id && g.endTime !== null && g.scores.length > 0,
  ).at(-1) ?? null;
}

export function lobbyStatus(update: LobbyUpdate | null) {
  if (update === null) return { live: false, label: 'нет данных', detail: 'Опрос лобби не запущен' };
  if (update.error !== null) {
    return { live: false, label: 'нет связи', detail: update.error + ' · повторю автоматически' };
  }
  if (update.at === null) {
    return { live: false, label: 'подключаюсь…', detail: 'Жду первый ответ osu!' };
  }
  return { live: true, label: 'собираю', detail: 'Последний ответ в ' + new Date(update.at).toLocaleTimeString() };
}
