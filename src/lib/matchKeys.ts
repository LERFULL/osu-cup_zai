import type { MatchState } from './types';

type Key = Pick<KeyboardEvent, 'code' | 'key' | 'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey' | 'repeat' | 'isComposing'>;

export function canUndoAction(m: MatchState) {
  return !m.imported && (m.tournamentStatus === 'running' || (m.tournamentStatus === 'finished' && m.status === 'finished'))
    && m.actions.length > 0 && !m.isManualEdit && !m.isWalkover;
}

/** У некоторых клавиатур в WebView2 code пустой. В этом случае читаем символ. */
export function matchLetter(e: Pick<Key, 'code' | 'key'>) {
  if (e.code && e.code !== 'Unidentified') return e.code;
  switch (e.key.toLowerCase()) {
    case 'b': case 'и': return 'KeyB';
    case 'p': case 'з': return 'KeyP';
    case 'c': case 'с': return 'KeyC';
    case 'z': case 'я': return 'KeyZ';
    default: return '';
  }
}

export function matchKey(e: Key, m: MatchState, cursor: number) {
  if (e.repeat || e.isComposing || e.altKey || e.shiftKey || e.metaKey) return null;
  const code = matchLetter(e);
  if (e.ctrlKey) {
    if (code === 'KeyC') return { kind: 'copy' } as const;
    if (code === 'KeyZ' && canUndoAction(m)) return { kind: 'undo' } as const;
    return null;
  }
  if (e.key === 'Escape') return { kind: 'close' } as const;
  if (m.imported || m.tournamentStatus !== 'running' || m.status === 'finished') return null;

  if (/^[0-9]$/.test(e.key)) {
    const index = e.key === '0' ? 9 : Number(e.key) - 1;
    return index < m.rows.length ? { kind: 'select', index } as const : null;
  }
  if (m.phase.kind === 'result') {
    const player = e.key === 'ArrowLeft' ? m.playerA : e.key === 'ArrowRight' ? m.playerB : null;
    return player === null ? null : { kind: 'winner', player } as const;
  }
  const row = m.rows[cursor];
  if (row?.state.kind !== 'free' || row.beatmap === null) return null;
  if (code === 'KeyB' && m.phase.kind === 'ban') return { kind: 'ban', slot: row.slotLabel } as const;
  if (code === 'KeyP' && m.phase.kind === 'pick') return { kind: 'pick', slot: row.slotLabel } as const;
  return null;
}
