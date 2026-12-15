import type { LobbyUpdate, LobbyGame } from './types';
import type { AirContext } from './payload';
import type {
  Bracket,
  EditorState,
  Match,
  MatchAction,
  MatchRow,
  MatchState,
  ModTag,
  Player,
  PlayerStats,
  RowState,
} from '@/lib/types';

// Минимальный турнир: двое, один матч, маппул из четырёх строк плюс тайбрейк.

export const A = 1;
export const B = 2;

const player = (id: number, nickname: string, osuUserId: number | null): Player => ({
  id,
  nickname,
  osuUserId,
  color: id === A ? '#ff6fb1' : '#5bc8f5',
  avatarPath: null,
  note: null,
  isArchived: false,
  createdAt: '2026-08-01T00:00:00Z',
});

const match = (patch: Partial<Match> = {}): Match => ({
  id: 10,
  tournamentId: 1,
  bracket: 'upper',
  round: 1,
  slotInBracket: 0,
  playerA: A,
  playerB: B,
  poolId: 5,
  status: 'running',
  winnerId: null,
  isWalkover: false,
  isManualEdit: false,
  firstBanBy: A,
  nextWinSlot: 11,
  nextLoseSlot: 12,
  startedAt: '2026-08-16T10:00:00Z',
  finishedAt: null,
  targetScore: 3,
  bansEach: 1,
  lobbyId: null,
  scoreA: 0,
  scoreB: 0,
  bonusA: 0,
  bonusB: 0,
  ...patch,
});

export const row = (slotLabel: string, mod: ModTag, state: RowState): MatchRow => ({
  slotLabel,
  mod,
  beatmap: null,
  starRatingWithMods: 5.5,
  state,
});

export const action = (n: number, type: MatchAction['type'], slotLabel: string, extra: Partial<MatchAction> = {}): MatchAction => ({
  n,
  type,
  actorId: null,
  slotLabel,
  winnerId: null,
  source: 'manual',
  at: '2026-08-16T10:00:00Z',
  ...extra,
});

export const state = (patch: Partial<MatchState> = {}): MatchState => ({
  ...match(),
  tournamentStatus: 'running',
  imported: false,
  firstBanRule: 'random',
  tournamentName: 'Кубок',
  players: [
    { playerId: A, nickname: 'NAGISA', seed: 1, color: '#ff6fb1', avatarPath: null, placement: null, isRookie: false },
    { playerId: B, nickname: 'MEI', seed: 4, color: '#5bc8f5', avatarPath: null, placement: null, isRookie: false },
  ],
  rows: [
    row('NM1', 'NM', { kind: 'free' }),
    row('NM2', 'NM', { kind: 'free' }),
    row('HD1', 'HD', { kind: 'free' }),
    row('HR1', 'HR', { kind: 'free' }),
    row('TB', 'TB', { kind: 'locked', hint: 'откроется' }),
  ],
  actions: [],
  phase: { kind: 'ban', actor: A, done: 0, total: 2 },
  target: 3,
  matchPoint: [],
  ...patch,
});

const stats = (): PlayerStats => ({
  playerId: A,
  tournaments: 3,
  tournamentWins: 1,
  placements: [1, 3],
  matches: 9,
  matchWins: 6,
  maps: 34,
  mapWins: 20,
  bestMod: 'HD',
  worstMod: 'DT',
  favouriteBeatmap: null,
  byMod: [],
  history: [],
  versus: [{ playerId: B, nickname: 'MEI', wins: 2, losses: 1 }],
  lobbyMaps: 0,
  lobbyPassed: 0,
  lobbyAvgAccuracy: null,
  lobbyAvgMiss: null,
  lobbyBestAccuracy: null,
  lobbyBestCombo: null,
  lobbyRecent: [],
});

export function context(patch: Partial<AirContext> = {}): AirContext {
  const bracket: Bracket = {
    id: 1,
    name: 'Кубок',
    status: 'running',
    imported: false,
    bracketSize: 4,
    targetScore: { default: 3, rounds: {} },
    bansPerRound: { default: 1, rounds: {} },
    firstBan: 'random',
    noRepeatPool: false,
    poolByRound: {},
    grandAdvantage: 0,
    byeSeeds: [],
    createdAt: '2026-08-01T00:00:00Z',
    finishedAt: null,
    prize: null,
    players: [
      { playerId: A, nickname: 'NAGISA', seed: 1, color: '#ff6fb1', avatarPath: null, placement: null, isRookie: false },
      { playerId: B, nickname: 'MEI', seed: 4, color: '#5bc8f5', avatarPath: null, placement: null, isRookie: false },
    ],
    poolIds: [5],
    matches: [
      match(),
      match({ id: 11, playerA: null, playerB: null, round: 2, status: 'pending' }),
      match({ id: 12, bracket: 'lower', playerA: null, playerB: null, status: 'pending' }),
    ],
    problems: [],
    standings: [],
  };

  const editor: EditorState = {
    rounds: [
      {
        key: 'upper:1',
        bracket: 'upper',
        round: 1,
        title: 'Верхняя, раунд 1',
        target: 3,
        bans: 1,
        targetOwn: false,
        bansOwn: false,
        poolId: 5,
        playingPoolId: 5,
        playingPoolName: 'Раунд 1',
        poolPlayable: 4,
        poolHasTiebreaker: true,
        matches: 1,
        played: 0,
        started: true,
        notes: [],
      },
    ],
    byes: [],
    checks: [],
    overlaps: [],
    edits: [],
    undoBlocked: null,
    matchesTotal: 2,
    matchesStarted: 1,
    matchesPlayed: 0,
    projectedMatches: 2,
    emergencyAvailable: true,
  };

  return {
    bracket,
    players: [player(A, 'NAGISA', 4001), player(B, 'MEI', null)],
    editor,
    pools: [],
    stats: new Map([[A, stats()]]),
    profiles: new Map(),
    logs: [],
    prize: null,
    ...patch,
  };
}

export const update = (patch: Partial<LobbyUpdate> = {}): LobbyUpdate => ({
  matchId: 10, roomId: 777, revision: 1, currentGameId: null,
  at: '2026-08-16T10:01:00Z', games: [], users: [], error: null, ...patch,
});

export const game = (patch: Partial<LobbyGame> = {}): LobbyGame => ({
  gameId: 501, beatmapId: 1234, beatmapsetId: 500, title: 'North',
  startTime: '2026-08-16T10:00:00Z', endTime: '2026-08-16T10:03:00Z',
  mods: [], totalLength: 180, scores: [{
    userId: 4001, totalScore: 777777, accuracy: 0.98, maxCombo: 800,
    passed: true, rank: null, mods: [], great: 900, ok: 10, meh: 3, miss: 2,
  }], ...patch,
});
