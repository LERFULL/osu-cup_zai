import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as ipc from '@/lib/ipc';
import type { MatchState } from '@/lib/types';
import { useAir } from './store';
import { A, B, action, context, row, state, update } from './testFixtures';
import type { AirStatus } from './types';

vi.mock('@/lib/ipc', () => ({
  tournamentBracket: vi.fn(), tournamentEditor: vi.fn(), prizeState: vi.fn(),
  listPlayers: vi.fn(), listPools: vi.fn(), playerStats: vi.fn(), airProfiles: vi.fn(),
  matchState: vi.fn(), lobbySnapshot: vi.fn(), airLobbyStart: vi.fn(), airLobbyStop: vi.fn(),
  onAirViewers: vi.fn(), onAirLobby: vi.fn(), airStart: vi.fn(), airStop: vi.fn(),
  airScene: vi.fn(), airPatch: vi.fn(), airNoteShow: vi.fn(), airStatus: vi.fn(),
}));

const status: AirStatus = {
  live: true, tournamentId: 1, startedAt: '2026-08-16T10:00:00Z',
  localUrl: '', port: 1234, aired: null, lobby: null,
};
const offline = { ...status, live: false, startedAt: null, tournamentId: null };
const initial = useAir.getInitialState();
const get = useAir.getState;
const queue = () => get().proposals.map((p) => p.id);
const banned = (slot = 'NM1') => state({
  actions: [action(1, 'ban', slot, { actorId: A })],
  rows: [row(slot, 'NM', { kind: 'banned', by: A, n: 1 })],
});

let clock = Date.parse('2026-08-16T10:01:00Z');
let match: MatchState;
let ctx: ReturnType<typeof context>;

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('window', { setInterval, clearInterval });
  clock += 3600000;
  vi.setSystemTime(clock);
  vi.resetAllMocks();
  ctx = context();
  match = state({ lobbyId: 777 });
  vi.mocked(ipc.tournamentBracket).mockImplementation(() => Promise.resolve(ctx.bracket));
  vi.mocked(ipc.tournamentEditor).mockResolvedValue(ctx.editor);
  vi.mocked(ipc.listPlayers).mockResolvedValue(ctx.players);
  vi.mocked(ipc.listPools).mockResolvedValue([]);
  vi.mocked(ipc.playerStats).mockResolvedValue(ctx.stats.get(A)!);
  vi.mocked(ipc.airProfiles).mockResolvedValue([]);
  vi.mocked(ipc.prizeState).mockResolvedValue(null);
  vi.mocked(ipc.matchState).mockImplementation(() => Promise.resolve(match));
  vi.mocked(ipc.lobbySnapshot).mockResolvedValue(update());
  vi.mocked(ipc.airStart).mockResolvedValue(status);
  vi.mocked(ipc.airStatus).mockResolvedValue(status);
  vi.mocked(ipc.airStop).mockResolvedValue(offline);
  vi.mocked(ipc.airScene).mockResolvedValue(undefined);
  vi.mocked(ipc.airNoteShow).mockResolvedValue([]);
  vi.mocked(ipc.onAirViewers).mockResolvedValue(vi.fn());
  vi.mocked(ipc.onAirLobby).mockResolvedValue(vi.fn());
  useAir.setState({ ...initial, ctx, status, tournamentId: 1, standby: true }, true);
});

afterEach(async () => {
  await get().stop();
  useAir.setState(initial, true);
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe('синхронизация пульта', () => {
  it('не дублирует представление и бан при обрыве и восстановлении связи', async () => {
    useAir.setState({ status: offline });
    await get().start();
    await get().tick();
    const receive = vi.mocked(ipc.onAirLobby).mock.calls[0]![0];
    expect(queue()).toEqual(['matchIntro']);
    match = { ...banned(), lobbyId: 777 };
    await get().tick();
    receive(update({ revision: 10, error: 'offline' }));
    await get().tick();
    expect(get().lobby?.error).toBe('offline');
    receive(update({ revision: 11 }));
    receive(update({ revision: 10, error: 'offline' }));
    receive(update({ revision: 12, roomId: 888 }));
    receive(update({ revision: 13, matchId: 12 }));
    await get().tick();
    expect(get().lobby).toEqual(update({ revision: 11 }));
    expect(queue()).toEqual(['matchIntro', 'banReveal']);
    await get().stop();
    receive(update({ revision: 14 }));
    expect(get().lobby).toBeNull();
    expect(ipc.airLobbyStop).not.toHaveBeenCalled();
  });

  it('смена комнаты, снятие привязки и смена матча не управляют чужими опросами', async () => {
    await get().tick();
    match = { ...match, lobbyId: 888 };
    vi.mocked(ipc.lobbySnapshot).mockResolvedValue(update({ roomId: 888, revision: 2 }));
    await get().tick();
    expect(get().lobby?.roomId).toBe(888);
    expect(queue()).toEqual(['matchIntro']);
    match = state();
    await get().tick();
    expect(get().lobby).toBeNull();
    match = state({ id: 11, lobbyId: 999 });
    ctx.bracket.matches = [match];
    vi.setSystemTime(clock + 2200);
    vi.mocked(ipc.lobbySnapshot).mockResolvedValue(update({ roomId: 999, matchId: 11 }));
    await get().tick();
    expect(get().lobby?.roomId).toBe(999);
    expect(queue()).toEqual(['matchIntro']);
    expect(ipc.airLobbyStop).not.toHaveBeenCalled();
    expect(ipc.airLobbyStart).not.toHaveBeenCalled();
  });

  it('обновляет снимок без событий и убирает остановленный опрос', async () => {
    await get().tick();
    expect(get().lobby?.roomId).toBe(777);
    vi.mocked(ipc.lobbySnapshot).mockResolvedValue(null);
    vi.setSystemTime(clock + 16000);
    await get().tick();
    expect(get().lobby).toBeNull();
    expect(queue()).toEqual(['matchIntro']);
  });

  it('отменяет кадры заменённого бана даже при прежнем размере журнала', async () => {
    await get().tick();
    match = banned();
    await get().tick();
    match = banned('NM2');
    await get().tick();
    expect(queue()).toEqual(['matchIntro', 'banReveal']);
    expect(get().proposals[1]?.label).toContain('NM2');
    match = state();
    await get().tick();
    expect(queue()).toEqual(['matchIntro']);
  });

  it('не отправляет в эфир отменённые действия после паузы и сброса', async () => {
    await get().tick();
    get().pushScene('idle');
    match = banned();
    await get().tick();
    ctx.bracket.status = 'stopped';
    vi.setSystemTime(clock + 2100);
    await get().tick();
    expect(get().watching).toBeNull();
    expect(get().lobby).toBeNull();
    expect(queue()).toEqual(['idle']);
    ctx.bracket.status = 'running';
    vi.setSystemTime(clock + 4300);
    await get().tick();
    expect(queue()).toEqual(['idle', 'matchIntro']);
    match = state({ status: 'pending' });
    await get().tick();
    expect(queue()).toEqual(['idle']);
    expect(get().watching).toBeNull();
  });

  it('при опережающей сетке выводит итог один раз и снимает его при отмене', async () => {
    await get().tick();
    match = state({
      status: 'finished', winnerId: B, scoreB: 3,
      actions: [action(1, 'result', 'NM1', { winnerId: B })],
      rows: [row('NM1', 'NM', { kind: 'played', winner: B, n: 1 })],
    });
    ctx.bracket.matches = [match];
    vi.setSystemTime(clock + 2100);
    await get().tick();
    await get().tick();
    expect(queue()).toEqual(['matchIntro', 'mapResult', 'matchResult']);
    match = state();
    ctx.bracket.matches = [match];
    vi.setSystemTime(clock + 4300);
    await get().tick();
    expect(queue()).toEqual(['matchIntro']);
    expect(get().watching?.status).toBe('running');
  });

  it('перекрывающиеся тики не читают один матч дважды', async () => {
    await Promise.all([get().tick(), get().tick(), get().tick()]);
    expect(ipc.matchState).toHaveBeenCalledTimes(1);
    expect(queue()).toEqual(['matchIntro']);
  });

  it('поздний снимок старого эфира не попадает в новую сессию', async () => {
    vi.mocked(ipc.lobbySnapshot).mockImplementationOnce(() => new Promise((resolve) => {
      useAir.setState({ status: { ...status, startedAt: '2026-08-16T12:00:00Z' }, watching: null });
      resolve(update());
    }));
    await get().tick();
    expect(get().lobby).toBeNull();
    expect(get().watching).toBeNull();
    expect(queue()).toEqual([]);
  });

  it('длительность отложенного кадра отсчитывается от показа, заморозка сохраняет кадр', async () => {
    useAir.setState({ status: offline });
    await get().start();
    await get().tick();
    vi.setSystemTime(clock + 60000);
    get().beginShow();
    await get().tick();
    expect(get().airing?.id).toBe('matchIntro');
    expect(Date.parse(get().airing!.layers[0]!.since)).toBe(clock + 60000);
    get().freeze(true);
    vi.setSystemTime(clock + 90000);
    await get().tick();
    expect(get().airing?.id).toBe('matchIntro');
    get().freeze(false);
    await get().tick();
    expect(get().airing?.id).toBe('matchLive');
  });

  it('недоступные профили osu! не блокируют локальные данные турнира', async () => {
    vi.mocked(ipc.airProfiles).mockImplementation(() => new Promise(() => {}));
    useAir.setState({ ctx: null });
    await get().refreshContext();
    expect(get().ctx?.bracket.id).toBe(1);
    expect(get().ctx?.profiles.size).toBe(0);
    expect(get().error).toBeNull();
  });
});
