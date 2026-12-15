import { describe, expect, it } from 'vitest';
import type { Beatmap } from '@/lib/types';
import { applySnapshot, gameFor, latestLobby, lobbyStatus, matchLobbyId } from './lobby';
import { A, action, game, row, state, update } from './testFixtures';

const match = state({ lobbyId: 777 });
const map = { beatmapId: 1234 } as Beatmap;

describe('данные лобби', () => {
  it('принимает номер и адрес комнаты, отклоняет ссылки на профили и карты', () => {
    for (const value of ['777', ' https://osu.ppy.sh/community/matches/777?foo=1 ', '/mp/777', 'osu.ppy.sh/matches/777/']) {
      expect(matchLobbyId(value)).toBe(777);
    }
    for (const value of ['', '0', '-1', '1.2', '12e3', '9007199254740992',
      'https://osu.ppy.sh/users/777', 'https://osu.ppy.sh/beatmaps/777',
      'https://example.com/mp/777', '1777/extra']) {
      expect(matchLobbyId(value)).toBeNull();
    }
  });

  it('отбрасывает чужую комнату, старые и повторные события', () => {
    const current = update({ revision: 17 });
    for (const next of [update(), update({ revision: 17, error: 'старая ошибка' }),
      update({ matchId: 11, revision: 18 }), update({ roomId: 999, revision: 19 })]) {
      expect(latestLobby(match, current, next)).toBe(current);
    }
    expect(latestLobby({ ...match, lobbyId: null }, current, current)).toBeNull();
    expect(latestLobby({ ...match, lobbyId: 778 }, current, current)).toBeNull();
  });

  it('пустой снимок убирает индикатор связи, если за время чтения не было событий', () => {
    const previous = update();
    const newer = update({ revision: 2 });
    expect(applySnapshot(match, previous, previous, null)).toBeNull();
    expect(applySnapshot(match, previous, newer, null)).toBe(newer);
    expect(applySnapshot(match, null, newer, previous)).toBe(newer);
  });

  it('различает ожидание, сбой и восстановление связи', () => {
    expect(lobbyStatus(null).live).toBe(false);
    expect(lobbyStatus(update({ at: null })).label).toBe('подключаюсь…');
    const offline = update({ error: 'таймаут', revision: 10 });
    expect(lobbyStatus(offline)).toMatchObject({ live: false, label: 'нет связи' });
    expect(lobbyStatus(offline).detail).toContain('таймаут');
    const recovered = latestLobby(match, offline, update({ revision: 11 }));
    expect(lobbyStatus(recovered)).toMatchObject({ live: true, label: 'собираю' });
  });

  it('показывает прогресс только для текущей карты и пока есть связь', () => {
    const playing = state({ lobbyId: 777, rows: [
      { ...row('HD1', 'HD', { kind: 'playing', by: A }), beatmap: map },
    ] });
    const current = game({ endTime: null, scores: [] });
    const lobby = update({ currentGameId: 501, games: [current] });
    expect(gameFor(lobby, playing, 'playing')).toBe(current);
    for (const patch of [{ error: 'offline' }, { currentGameId: 502 }, { roomId: 999 },
      { games: [game()] }, { games: [{ ...current, beatmapId: 5678 }] }]) {
      expect(gameFor({ ...lobby, ...patch }, playing, 'playing')).toBeNull();
    }
  });

  it('результат берёт последнюю завершённую игру нужной карты со скорами', () => {
    const played = state({
      lobbyId: 777, rows: [{ ...row('HD1', 'HD', { kind: 'played', winner: A, n: 2 }), beatmap: map }],
      actions: [action(1, 'pick', 'HD1'), action(2, 'result', 'HD1', { winnerId: A })],
    });
    const chosen = game({ gameId: 502 });
    const games = [game(), chosen, game({ gameId: 503, beatmapId: 42 }),
      game({ gameId: 504, scores: [] }), game({ gameId: 505, endTime: null })];
    expect(gameFor(update({ games, error: 'offline' }), played, 'played')).toBe(chosen);
    expect(gameFor(update({ games: games.slice(2) }), played, 'played')).toBeNull();
    expect(gameFor(update({ games }), match, 'played')).toBeNull();
  });
});
