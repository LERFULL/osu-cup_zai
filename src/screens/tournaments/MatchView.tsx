import { useCallback, useEffect, useRef, useState } from 'react';
import { Avatar, Button, Empty, MapRow, Menu, MenuItem, MenuSeparator, Switch } from '@/components';
import type { MapRowEnd } from '@/components';
import type {
  Beatmap,
  MatchRow,
  MatchState,
  ModTag,
  Pool,
  PrizeView,
  TournamentPlayer,
} from '@/lib/types';
import { coverUrl } from '@/lib/format';
import * as ipc from '@/lib/ipc';
import { canUndoAction, matchKey } from '@/lib/matchKeys';
import { copyImage, renderMatchImage } from '@/lib/exportImage';
import { MatchCorrection, type Correction } from './editor/MatchCorrection';
import { useAir } from '@/lib/air/store';
import { applySnapshot, latestLobby, lobbyStatus, matchLobbyId } from '@/lib/air/lobby';
import type { LobbyUpdate } from '@/lib/air/types';
import { useApp } from '@/store/app';
import { Panel } from '@/screens/air/Panel';
import s from './MatchView.module.css';

interface Props {
  id: number;
  onClose: () => void;
}

/** Подписка до чтения снимка закрывает гонку с первым ответом osu!. */
function useMatchLobby(matchId: number, roomId: number | null) {
  const [snapshot, setSnapshot] = useState<LobbyUpdate | null>(null);
  useEffect(() => {
    setSnapshot(null);
    if (roomId === null) return;
    const binding = { id: matchId, lobbyId: roomId };
    let disposed = false;
    let off: (() => void) | undefined;
    let current: LobbyUpdate | null = null;
    const receive = (update: LobbyUpdate) => {
      if (disposed) return;
      current = latestLobby(binding, current, update);
      setSnapshot(current);
    };
    let reading = false;
    const refresh = async () => {
      if (reading || disposed) return;
      reading = true;
      const before = current;
      const result = await ipc.lobbySnapshot(matchId).catch(() => null);
      reading = false;
      if (disposed) return;
      current = applySnapshot(binding, before, current, result);
      setSnapshot(current);
    };
    void ipc.onAirLobby(receive).then((unsubscribe) => {
      if (disposed) unsubscribe();
      else off = unsubscribe;
    }).catch(() => undefined).then(() => {
      if (!disposed) void refresh();
    });
    // Восстановление при пропущенном событии WebView, без нового запроса к osu!.
    const timer = window.setInterval(() => void refresh(), 15000);
    return () => {
      disposed = true;
      off?.();
      window.clearInterval(timer);
    };
  }, [matchId, roomId]);
  return latestLobby({ id: matchId, lobbyId: roomId }, null, snapshot);
}

/** Строка состояния: чей ход и что он делает. */
function turnLine(m: MatchState, name: (id: number | null) => string): string {
  if (m.tournamentStatus === 'stopped') return 'Турнир остановлен';
  if (m.tournamentStatus === 'seeded' || m.tournamentStatus === 'draft') return 'Сначала запусти турнир';
  if (m.players.length < 2 && m.phase.kind !== 'finished') return 'Ждём второго участника';
  switch (m.phase.kind) {
    case 'notStarted':
      return m.poolId === null ? 'Выбери маппул' : 'Можно начинать матч';
    case 'ban':
      return `Ход ${name(m.phase.actor)} — бан ${Math.floor(m.phase.done / 2) + 1} из ${
        m.phase.total / 2
      }`;
    case 'pick':
      return `Ход ${name(m.phase.actor)} — пик`;
    case 'result':
      return `Кто выиграл ${m.phase.slotLabel}?`;
    case 'finished':
      return m.phase.winner === null ? 'Матч завершён' : `Победил ${name(m.phase.winner)}`;
  }
}

/** Сумма, которая заметна, когда растёт: подмена цифры на месте глазом не ловится. */
function Money({ value, className }: { value: number; className?: string | undefined }) {
  const previous = useRef(value);
  const [bump, setBump] = useState(false);

  useEffect(() => {
    if (previous.current === value) return;
    previous.current = value;
    setBump(true);
    const t = window.setTimeout(() => setBump(false), 560);
    return () => window.clearTimeout(t);
  }, [value]);

  return (
    <span
      className={[className, bump ? s.fundBump : null].filter(Boolean).join(' ')}
    >
      {value.toLocaleString('ru-RU')} ₽
    </span>
  );
}

/** Полоса живого фонда: что на кону и сколько каждый уже взял. */
function FundBar({
  m,
  prize,
  name,
}: {
  m: MatchState;
  prize: PrizeView | null;
  name: (id: number | null) => string;
}) {
  if (prize === null) return null;
  const stake = prize.live.find((l) => l.matchId === m.id) ?? null;

  const bank = (pid: number | null) =>
    pid === null ? 0 : (prize.rows.find((r) => r.playerId === pid)?.total ?? 0);
  const head = (pid: number | null) =>
    pid === null
      ? 0
      : (stake === null
          ? prize.heads.find((h) => h.playerId === pid)?.amount ?? 0
          : m.playerA === pid
            ? stake.headA
            : stake.headB);

  // Показываем, только если деньгам есть место в этом матче: цена победы,
  // головы или живой счётчик карт. Движок мест без надстроек здесь молчит —
  // его цифры появятся на пьедестале.
  const mapPrice = prize.mapPrice;
  const mapsLive =
    mapPrice !== null &&
    (stake?.mapsA ?? 0) + (stake?.mapsB ?? 0) > 0;
  const winPrice = stake?.winPrice ?? 0;
  const headsLive = head(m.playerA) > 0 || head(m.playerB) > 0;
  if (winPrice <= 0 && !headsLive && !mapsLive) return null;

  return (
    <div className={s.fund}>
      <div className={s.fundSide}>
        <span className={s.fundLabel}>{name(m.playerA)} взял</span>
        <Money value={bank(m.playerA)} className={s.fundSum} />
        {head(m.playerA) > 0 ? (
          <span className={s.headChip} title="Снимается победой над ним">
            голова {head(m.playerA).toLocaleString('ru-RU')} ₽
          </span>
        ) : null}
      </div>

      <div className={s.fundMid}>
        {winPrice > 0 ? (
          <span className={s.fundStake}>победа {winPrice.toLocaleString('ru-RU')} ₽</span>
        ) : null}
        {mapPrice !== null ? (
          <span className={s.fundPer}>
            карта {mapPrice.loss.toLocaleString('ru-RU')} ₽ · победная{' '}
            {mapPrice.win.toLocaleString('ru-RU')} ₽
          </span>
        ) : null}
        {mapsLive && m.phase.kind !== 'finished' ? (
          <span className={s.fundHint}>победные удвоятся по итогу матча</span>
        ) : null}
      </div>

      <div className={`${s.fundSide} ${s.fundSideRight}`}>
        {head(m.playerB) > 0 ? (
          <span className={s.headChip} title="Снимается победой над ним">
            голова {head(m.playerB).toLocaleString('ru-RU')} ₽
          </span>
        ) : null}
        <Money value={bank(m.playerB)} className={s.fundSum} />
        <span className={s.fundLabel}>взял {name(m.playerB)}</span>
      </div>
    </div>
  );
}

export function MatchView({ id, onClose }: Props) {
  const [m, setM] = useState<MatchState | null>(null);
  const [pools, setPools] = useState<Pool[]>([]);
  const [prize, setPrize] = useState<PrizeView | null>(null);
  const [menu, setMenu] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const roomId = m?.tournamentStatus === 'running' && m.status !== 'finished' ? m.lobbyId : null;
  const lobby = useMatchLobby(id, roomId);
  const connection = lobbyStatus(lobby);

  /**
   * Эфир идёт. Панель встаёт рядом с судейством, потому что хост судит здесь,
   * а уходить за кадрами на другой экран — это ровно то время, которое эфир
   * должен экономить.
   */
  const airLive = useAir((st) => st.status?.live === true && st.status.tournamentId === m?.tournamentId);
  const [busy, setBusy] = useState(false);
  const active = useRef(false);
  const [ask, setAsk] = useState<Correction | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(null), 2500);
    return () => window.clearTimeout(timer);
  }, [copied]);

  // Подсказки первого матча: показываются, пока пользователь не сказал
  // «больше не показывать». Решение живёт в конфиге — на весь приложение.
  const hintsSeen = useApp((st) => st.status?.matchHintsSeen ?? true);
  const [hintsOpen, setHintsOpen] = useState(() => !hintsSeen);
  const [noMoreHints, setNoMoreHints] = useState(false);

  async function closeHints() {
    setHintsOpen(false);
    if (!noMoreHints) return;
    try {
      await ipc.setMatchHintsSeen();
      useApp.setState((st) =>
        st.status === null ? {} : { status: { ...st.status, matchHintsSeen: true } },
      );
    } catch {
      // Не запомнилось — в следующий раз спросим снова, это не ошибка.
    }
  }

  const reload = useCallback(async () => {
    try {
      const [state, list] = await Promise.all([ipc.matchState(id), ipc.listPools()]);
      setM(state);
      setPools(list);
      setError(null);
      // Фонд не должен ронять экран матча: нет его или не читается — полосы
      // просто не будет.
      try {
        setPrize(await ipc.prizeState(state.tournamentId));
      } catch {
        setPrize(null);
      }
    } catch (e) {
      setError(String(e));
    }
  }, [id]);

  useEffect(() => {
    void reload();
  }, [reload]);

  /** Любое действие возвращает состояние целиком — держим только его. */
  const run = useCallback(async (work: () => Promise<MatchState>) => {
    if (active.current) return;
    active.current = true;
    setBusy(true);
    try {
      const next = await work();
      setM(next);
      setError(null);
      // Живой фонд обновляется вместе с матчем: взятая карта меняет цифру.
      try {
        setPrize(await ipc.prizeState(next.tournamentId));
      } catch {
        setPrize(null);
      }
    } catch (e) {
      setError(String(e));
    } finally {
      active.current = false;
      setBusy(false);
    }
  }, []);

  const copy = useCallback(async () => {
    if (!m || active.current) return;
    try {
      const result = await copyImage(await renderMatchImage(m), `match-${m.id}.png`);
      setCopied(result === 'clipboard' ? 'Скопировано' : 'PNG скачан');
    } catch (e) {
      setError(String(e));
    }
  }, [m]);

  const [cursor, setCursor] = useState(0);
  const slots = useRef<(HTMLDivElement | null)[]>([]);

  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if (m === null || hintsOpen || ask || menu || active.current || e.defaultPrevented) return;
      if (e.target instanceof HTMLElement &&
          (e.target.isContentEditable || e.target.closest('input,textarea,select,[role="dialog"]'))) return;
      const action = matchKey(e, m, cursor);
      if (!action) return;
      e.preventDefault();
      switch (action.kind) {
        case 'close': onClose(); break;
        case 'copy': void copy(); break;
        case 'undo': void run(() => ipc.undoMatchAction(id)); break;
        case 'select':
          setCursor(action.index);
          slots.current[action.index]?.scrollIntoView({ block: 'nearest' });
          break;
        case 'ban': void run(() => ipc.banSlot(id, action.slot)); break;
        case 'pick': void run(() => ipc.pickSlot(id, action.slot)); break;
        case 'winner': void run(() => ipc.recordResult(id, action.player)); break;
      }
    }
    // Кнопки строки останавливают всплытие, чтобы Enter не нажал её дважды.
    // Команды судьи должны работать и после клика по этим кнопкам.
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [m, cursor, id, onClose, run, hintsOpen, menu, ask, copy]);

  if (m === null) {
    return (
      <div className={s.screen}>
        <header className={s.bar}>
          <button className={s.back} onClick={onClose} type="button">
            ← К сетке
          </button>
        </header>
        <div className={s.body}>
          <Empty title={error ?? 'Читаю матч…'} />
        </div>
      </div>
    );
  }

  const state = m;
  const byId = new Map<number, TournamentPlayer>(state.players.map((p) => [p.playerId, p]));
  const name = (pid: number | null) =>
    pid === null ? '—' : (byId.get(pid)?.nickname ?? 'игрок');
  const color = (pid: number | null) =>
    pid === null ? 'var(--txt3)' : (byId.get(pid)?.color ?? 'var(--txt3)');
  const avatar = (pid: number | null) =>
    pid === null ? null : (byId.get(pid)?.avatarPath ?? null);

  const playing = state.tournamentStatus === 'running' && state.status !== 'finished' && state.players.length === 2;
  const canBan = playing && state.phase.kind === 'ban';
  const canPick = playing && state.phase.kind === 'pick';
  const waitingResult = playing && state.phase.kind === 'result';

  // Строки идут группами по мод-тегам — так маппул читается, а не сливается
  // в один длинный список.
  const groups: { mod: ModTag; rows: MatchRow[] }[] = [];
  for (const row of state.rows) {
    const last = groups[groups.length - 1];
    if (last !== undefined && last.mod === row.mod) last.rows.push(row);
    else groups.push({ mod: row.mod, rows: [row] });
  }

  /** Правая часть строки — состояние карты в матче. */
  function rowEnd(row: MatchRow, stars: number, map: Beatmap | null): MapRowEnd {
    switch (row.state.kind) {
      case 'banned':
        return { kind: 'ban', n: row.state.n };
      case 'played':
        return {
          kind: 'done',
          winner: name(row.state.winner),
          color: color(row.state.winner),
        };
      case 'playing':
        return { kind: 'live' };
      case 'locked':
        return { kind: 'lock', hint: row.state.hint };
      case 'free':
        return {
          kind: 'plain',
          stars,
          ...(map?.totalLength != null ? { length: map.totalLength } : {}),
          ...(map?.bpm != null ? { bpm: map.bpm } : {}),
        };
    }
  }

  return (
    <div className={s.screen}>
      <header className={s.bar}>
        <button className={s.back} onClick={onClose} type="button">
          ← К сетке
        </button>
        <span className={s.where}>
          {state.tournamentName} · раунд {state.round}
        </span>

        <div className={s.right}>
          <Button
            size="sm"
            disabled={busy || !canUndoAction(state)}
            onClick={() => void run(() => ipc.undoMatchAction(id))}
            title="Отменить последнее действие (Ctrl+Z)"
          >
            ↶ Отменить
          </Button>
          <Button size="sm" disabled={busy} onClick={() => void copy()} title="Скопировать картинку матча (Ctrl+C)">
            {copied ?? 'Картинкой'}
          </Button>
          {playing && <div className={s.wrap}>
            <Button size="sm" disabled={busy} onClick={() => setMenu(menu === 'more' ? null : 'more')}>
              ⋯
            </Button>
            <Menu open={menu === 'more'} onClose={() => setMenu(null)} align="right">
              {state.actions.length === 0
                ? pools.map((p) => (
                    <MenuItem
                      key={`pool-${p.id}`}
                      onClick={() => {
                        setMenu(null);
                        void run(() => ipc.setMatchPool(id, p.id));
                      }}
                      {...(p.id === state.poolId ? { note: 'сейчас играется этот' } : {})}
                    >
                      {p.id === state.poolId ? '✓ ' : '   '}
                      Маппул: {p.name}
                    </MenuItem>
                  ))
                : null}
              {state.actions.length === 0 && pools.length > 0 ? <MenuSeparator /> : null}

              {state.players.map((p) => (
                <MenuItem
                  key={p.playerId}
                  onClick={() => {
                    setMenu(null);
                    setAsk({ kind: 'walkover', winner: p });
                  }}
                  note="Карты в статистику не пойдут"
                >
                  Техническая победа: {p.nickname}
                </MenuItem>
              ))}
              <MenuSeparator />
              {state.players.map((p) => (
                <MenuItem
                  key={`manual-${p.playerId}`}
                  onClick={() => {
                    setMenu(null);
                    setAsk({ kind: 'score', winner: p });
                  }}
                  note="Журнал банов и пиков будет заменён"
                >
                  Ручной счёт, победил {p.nickname}
                </MenuItem>
              ))}
            </Menu>
          </div>}
        </div>
      </header>

      {ask !== null && playing && (
        <MatchCorrection m={state} players={state.players} ask={ask}
          title={`${name(state.playerA)} — ${name(state.playerB)}`}
          cancel={() => setAsk(null)}
          confirm={(work) => {
            setAsk(null);
            void run(work);
          }}
        />
      )}

      {error !== null ? <div className={s.error}>{error}</div> : null}

      <div className={s.body}>
        <div className={airLive ? s.withAir : undefined}>
        <div className={s.col}>
          <div className={s.score}>
            <div className={s.side}>
              <Avatar
                nickname={name(state.playerA)}
                color={color(state.playerA)}
                src={coverUrl(avatar(state.playerA))}
                size={44}
              />
              <span className={s.nick}>{name(state.playerA)}</span>
              {state.matchPoint.includes(state.playerA ?? -1) ? (
                <span className={s.mp}>матчпоинт</span>
              ) : null}
            </div>
            <div className={s.numbers}>
              {state.scoreA + state.bonusA} : {state.scoreB + state.bonusB}
              <span className={s.target}>
                до {state.target}
                {/* Преимущество сетки — часть счёта, но не сыгранная карта:
                    без пояснения счёт 1:0 до первой карты выглядит ошибкой. */}
                {state.bonusA + state.bonusB > 0
                  ? ` · преимущество +${state.bonusA + state.bonusB}`
                  : ''}
              </span>
            </div>
            <div className={`${s.side} ${s.sideRight}`}>
              {state.matchPoint.includes(state.playerB ?? -1) ? (
                <span className={s.mp}>матчпоинт</span>
              ) : null}
              <span className={s.nick}>{name(state.playerB)}</span>
              <Avatar
                nickname={name(state.playerB)}
                color={color(state.playerB)}
                src={coverUrl(avatar(state.playerB))}
                size={44}
              />
            </div>
          </div>

          <div className={s.turn}>{turnLine(state, name)}</div>

          <FundBar m={state} prize={prize} name={name} />

          {!playing ? null : state.poolId === null ? (
            <div className={s.setup}>
              <div className={s.setupTitle}>Маппул матча</div>
              <div className={s.chips}>
                {pools.length === 0 ? (
                  <span className={s.muted}>Маппулов нет — собери хотя бы один.</span>
                ) : (
                  pools.map((p) => (
                    <button
                      key={p.id}
                      className={s.chip}
                      type="button"
                      onClick={() => void run(() => ipc.setMatchPool(id, p.id))}
                    >
                      {p.name}
                    </button>
                  ))
                )}
              </div>
            </div>
          ) : state.firstBanBy === null ? (
            <div className={s.setup}>
              <div className={s.setupTitle}>
                Первый бан — {state.firstBanRule === 'random' ? 'жеребьёвка'
                  : state.firstBanRule === 'higherSeed' ? 'у высшего посева' : 'у низшего посева'}
              </div>
              <Button variant="primary" disabled={busy} onClick={() => void run(() => ipc.startMatch(id))}>
                Начать матч
              </Button>
              <span className={s.muted}>Или выбери первого вручную</span>
              <div className={s.chips}>
                {state.players.map((p) => (
                  <button
                    key={p.playerId}
                    className={s.chip}
                    type="button"
                    disabled={busy}
                    onClick={() => void run(() => ipc.setMatchFirstBan(id, p.playerId))}
                  >
                    {p.nickname}
                  </button>
                ))}
              </div>
            </div>
          ) : null}

          {/* Лобби нужно эфиру: без него он покажет счёт по картам, но без
              очков, точности и комбо. Матчу оно не нужно вовсе, поэтому поле
              необязательное и стоит одной строкой. Привязка сразу включает
              сбор статистики — отдельной кнопки «начать опрос» нет. */}
          {playing && <div className={s.lobby}>
            <span className={s.lobbyLabel}>Лобби osu!</span>
            {state.lobbyId === null ? (
              <button
                className={s.lobbyLink}
                type="button"
                onClick={() => {
                  const raw = window.prompt(
                    'Ссылка на мультиплеерный матч или его номер. Статистика карт пойдёт в турнирный профиль игроков.',
                  );
                  if (raw === null) return;
                  const found = matchLobbyId(raw);
                  if (found === null) {
                    setError('В этой строке нет номера матча');
                    return;
                  }
                  void run(async () => {
                    await ipc.setMatchLobby(id, found);
                    return ipc.matchState(id);
                  });
                }}
              >
                привязать
              </button>
            ) : (
              <>
                <a
                  className={s.lobbyId}
                  href={`https://osu.ppy.sh/community/matches/${state.lobbyId}`}
                  target="_blank"
                  rel="noreferrer"
                >
                  {state.lobbyId}
                </a>
                <span
                  role="status"
                  className={[s.lobbyState, connection.live ? s.lobbyLive : s.lobbyIdle].join(' ')}
                  title={connection.detail}
                >
                  {connection.label}
                </span>
                {lobby?.error && <span className={s.lobbyError}>{connection.detail}</span>}
                <button
                  className={s.lobbyLink}
                  type="button"
                  onClick={() =>
                    void run(async () => {
                      await ipc.setMatchLobby(id, null);
                      return ipc.matchState(id);
                    })
                  }
                >
                  снять
                </button>
              </>
            )}
          </div>}

          <div className={s.pool}>
            {groups.map((group) => (
              <div key={group.rows[0]?.slotLabel} className={s.group}>
                {group.rows.map((row) => {
                  const index = state.rows.indexOf(row);
                  const clickable = row.beatmap !== null && row.state.kind === 'free' && (canBan || canPick) && !busy;
                  const map = row.beatmap;
                  const stars = row.starRatingWithMods ?? map?.difficultyRating ?? 0;

                  return (
                    <div
                      key={row.slotLabel}
                      ref={(el) => { slots.current[index] = el; }}
                      className={[s.slot, index === cursor ? s.cursor : null]
                        .filter(Boolean)
                        .join(' ')}
                      onMouseMove={() => setCursor(index)}
                    >
                      <MapRow
                        {...rowEnd(row, stars, map)}
                        cover={coverUrl(map?.coverPath)}
                        title={map === null ? 'карта не подобрана' : `${map.artist} — ${map.title}`}
                        version={map?.version ?? ''}
                        mod={row.mod}
                        slot={row.slotLabel}
                        {...(clickable
                          ? {
                              onClick: () =>
                                void run(() =>
                                  canBan
                                    ? ipc.banSlot(id, row.slotLabel)
                                    : ipc.pickSlot(id, row.slotLabel),
                                ),
                            }
                          : {})}
                        {...(clickable
                          ? {
                              tools: (
                                <Button
                                  size="sm"
                                  {...(canPick ? ({ variant: 'primary' } as const) : {})}
                                  onClick={() =>
                                    void run(() =>
                                      canBan
                                        ? ipc.banSlot(id, row.slotLabel)
                                        : ipc.pickSlot(id, row.slotLabel),
                                    )
                                  }
                                >
                                  {canBan ? 'BAN' : 'PICK'}
                                </Button>
                              ),
                            }
                          : {})}
                        {...(waitingResult && row.state.kind === 'playing'
                          ? {
                              toolsPinned: true,
                              tools: (
                                <>
                                  <span className={s.who}>кто выиграл</span>
                                  {state.players.map((p) => (
                                    <Button
                                      key={p.playerId}
                                      size="sm"
                                      variant="primary"
                                      disabled={busy}
                                      onClick={() => void run(() => ipc.recordResult(id, p.playerId))}
                                    >
                                      {p.nickname}
                                    </Button>
                                  ))}
                                </>
                              ),
                            }
                          : {})}
                      />
                    </div>
                  );
                })}
              </div>
            ))}
          </div>

          <div className={s.keys}>
            {playing && '1–9 и 0 выбрать строку · B бан · P пик · ← → победитель · '}
            {canUndoAction(state) && 'Ctrl+Z отменить · '}Ctrl+C картинка · Esc к сетке
          </div>
        </div>

        {airLive ? <Panel /> : null}
        </div>
      </div>

      {/* Первая экскурсия по матчу — вуаль поверх экрана. */}
      {hintsOpen ? (
        <div className={s.hints}>
          <div className={s.hintsCard}>
            <div className={s.hintsTitle}>Первый матч — три вещи, которые стоит знать</div>
            <ul className={s.hintsList}>
              <li>
                <b>Строка состояния</b> под счётом подсказывает, чей сейчас ход и что он
                делает — бан или пик.
              </li>
              <li>
                <b>Наведи на пикнутую карту</b> — появятся кнопки победителей.
              </li>
              <li>
                <b>Ctrl+Z</b> отменяет последнее действие.
              </li>
            </ul>
            <div className={s.hintsCheck}>
              <Switch checked={noMoreHints} onChange={setNoMoreHints}>
                больше не показывать
              </Switch>
            </div>
            <div className={s.hintsActions}>
              <Button variant="primary" onClick={() => void closeHints()}>
                Понятно
              </Button>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}
