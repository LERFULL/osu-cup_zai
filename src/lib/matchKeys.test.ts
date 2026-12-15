import { describe, expect, it } from 'vitest';
import { tournamentHandlers } from './devTournaments';
import { matchKey } from './matchKeys';
import { MAPS } from './mock';
import type { Bracket, MatchState, Tournament } from './types';

function demo() {
  const handlers = tournamentHandlers({
    rows: () => Array.from({ length: 6 }, (_, i) => ({
      slotLabel: 'NM' + (i + 1), mod: 'NM', starRatingWithMods: null,
      beatmap: i === 5 ? null : MAPS[i] ?? null, state: { kind: 'free' },
    })),
    list: () => [{ id: 7, name: 'Тест', isLocked: false }],
    series: () => ({ name: '', poolIds: [] }),
    overlaps: () => [],
  });
  const call = <T,>(cmd: string, args: Record<string, unknown>) => {
    const handler = handlers[cmd];
    if (!handler) throw new Error(cmd);
    return handler(args) as T;
  };
  const { id } = call<Tournament>('create_tournament', { name: 'Кубок', targetScore: 2, bansPerRound: 1 });
  for (const nickname of ['Рей', 'Мэй']) {
    const player = call<{ id: number }>('create_player', { nickname });
    call('add_tournament_player', { id, playerId: player.id });
  }
  call('set_tournament_pools', { id, poolIds: [7] });
  call('set_tournament_rules', {
    id, targetScore: { default: 2, rounds: {} }, bansPerRound: { default: 1, rounds: {} },
    firstBan: 'higherSeed', noRepeatPool: true,
  });
  call('start_tournament', { id });
  const bracket = call<Bracket>('confirm_tournament', { id });
  const mid = bracket.matches[0]?.id;
  const match = (cmd: string, args = {}) => call<MatchState>(cmd, { id: mid, ...args });
  return { id, call, match, m: match('start_match') };
}

const key = (code: string, key: string, ctrlKey = false) => ({
  code, key, ctrlKey, repeat: false, altKey: false, metaKey: false, shiftKey: false, isComposing: false,
});

describe('судейство', () => {
  it('применяет первый бан по посеву, блокирует пустой слот и чужую фазу', () => {
    const { m, match } = demo();
    expect(m.firstBanBy).toBe(m.players.find((p) => p.seed === 1)?.playerId);
    expect(matchKey(key('KeyB', 'и'), m, 0)).toEqual({ kind: 'ban', slot: 'NM1' });
    expect(matchKey(key('KeyP', 'з'), m, 0)).toBeNull();
    expect(matchKey(key('KeyB', 'и'), m, 5)).toBeNull();
    expect(() => match('ban_slot', { slotLabel: 'NM6' })).toThrow();
  });

  it('Ctrl+C и Ctrl+Z работают при русской раскладке, автоповтор игнорируется', () => {
    const { match } = demo();
    const next = match('ban_slot', { slotLabel: 'NM1' });
    expect(matchKey(key('KeyC', 'с', true), next, 0)).toEqual({ kind: 'copy' });
    expect(matchKey(key('KeyZ', 'я', true), next, 0)).toEqual({ kind: 'undo' });
    expect(matchKey({ ...key('KeyB', 'и'), repeat: true }, next, 1)).toBeNull();
  });

  it('судит по символу без физического кода, поддерживает 0 и защищает импорт', () => {
    const { match, m } = demo();
    expect(matchKey(key('', 'И'), m, 1)).toEqual({ kind: 'ban', slot: 'NM2' });
    expect(matchKey(key('KeyQ', 'и'), m, 1)).toBeNull();
    expect(matchKey(key('Digit0', '0'), m, 0)).toBeNull();
    expect(matchKey(key('Digit0', '0'), { ...m, rows: [...m.rows, ...m.rows] }, 0))
      .toEqual({ kind: 'select', index: 9 });
    match('ban_slot', { slotLabel: 'NM1' });
    const next = match('ban_slot', { slotLabel: 'NM2' });
    expect(matchKey(key('Unidentified', 'з'), next, 2)).toEqual({ kind: 'pick', slot: 'NM3' });
    expect(matchKey(key('', 'c', true), next, 0)).toEqual({ kind: 'copy' });
    expect(matchKey(key('', 'я', true), next, 0)).toEqual({ kind: 'undo' });
    expect(matchKey(key('KeyZ', 'z', true), { ...next, imported: true }, 0)).toBeNull();
    const picked = match('pick_slot', { slotLabel: 'NM3' });
    expect(matchKey(key('ArrowRight', 'ArrowRight'), picked, 2)).toEqual({ kind: 'winner', player: m.playerB });
    expect(matchKey(key('ArrowLeft', 'ArrowLeft'), picked, 2)).toEqual({ kind: 'winner', player: m.playerA });
    expect(matchKey(key('Escape', 'Escape'), picked, 2)).toEqual({ kind: 'close' });
  });

  it('после остановки можно копировать счёт, игровые действия и отмена заблокированы', () => {
    const { call, id, match } = demo();
    match('ban_slot', { slotLabel: 'NM1' });
    call('stop_tournament', { id });
    const stopped = match('match_state');
    expect(matchKey(key('KeyC', 'c', true), stopped, 0)).toEqual({ kind: 'copy' });
    expect(matchKey(key('KeyB', 'b'), stopped, 1)).toBeNull();
    expect(matchKey(key('KeyZ', 'z', true), stopped, 0)).toBeNull();
    expect(() => match('ban_slot', { slotLabel: 'NM2' })).toThrow();
    expect(() => call('undo_tournament_edit', { id })).toThrow();
  });

  it('принимает только подтверждённую правку с подходящим счётом', () => {
    const { match, m } = demo();
    const args = { winnerId: m.playerA, scoreA: 2, scoreB: 0 };
    expect(() => match('set_match_manual_result', args)).toThrow();
    expect(() => match('set_match_manual_result', { ...args, winnerId: m.playerB, emergency: true })).toThrow();
    const done = match('set_match_manual_result', { ...args, emergency: true });
    expect(done.winnerId).toBe(m.playerA);
    expect(done.tournamentStatus).toBe('finished');
    expect(matchKey(key('KeyZ', 'z', true), done, 0)).toBeNull();
  });
});
