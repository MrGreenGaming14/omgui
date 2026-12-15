import type {VoiceTurn} from '../shared/voice';

export interface VoiceBlock {
  token: string;
  after: string | undefined;
  turns: readonly VoiceTurn[];
  ended: boolean;
}

function compareTurns(a: VoiceTurn, b: VoiceTurn): number {
  if (a.turn !== b.turn) return a.turn.length - b.turn.length || (a.turn < b.turn ? -1 : 1);
  return a.role === b.role ? 0 : a.role === 'user' ? -1 : 1;
}

export function updateVoiceTranscript(history: readonly VoiceBlock[], update: VoiceBlock): readonly VoiceBlock[] {
  const index = history.findIndex(block => block.token === update.token);
  const previous = history[index];
  if (previous?.ended) return history;
  const existing = previous?.turns ?? [];
  let changed: VoiceTurn[] | undefined;
  for (const turn of update.turns) {
    const textPresent = Boolean(turn.text.trim());
    if (!textPresent && !turn.isFinal) continue;
    const turns = changed ?? existing;
    let left = 0;
    let right = turns.length;
    while (left < right) {
      const middle = (left + right) >>> 1;
      if (compareTurns(turns[middle], turn) < 0) left = middle + 1;
      else right = middle;
    }
    const current = turns[left];
    const matched = current && compareTurns(current, turn) === 0;
    if (matched && (current.isFinal || current.text === turn.text && current.isFinal === turn.isFinal)) continue;
    if (!textPresent && !matched) continue;
    changed ??= existing.slice();
    if (textPresent) changed.splice(left, matched ? 1 : 0, turn);
    else changed.splice(left, 1);
  }
  let turns = changed ?? existing;
  if (update.ended && turns.some(turn => !turn.isFinal)) turns = turns.filter(turn => turn.isFinal);
  if (previous && !update.ended && turns === existing) return history;
  const block = {...(previous ?? update), turns, ended: update.ended};
  const next = history.slice();
  if (previous) next[index] = block;
  else next.push(block);
  return next;
}

export function voiceAnchors(messages: readonly {id: string}[] | undefined, history: readonly VoiceBlock[]) {
  const indexes = new Map<string, number>();
  messages?.forEach(({id}, index) => indexes.set(id, index));
  const anchors = new Map<number, VoiceBlock[]>();
  let position = -1;
  for (const block of history) {
    if (block.after !== undefined) position = Math.max(position, indexes.get(block.after) ?? -1);
    const nearby = anchors.get(position);
    if (nearby) nearby.push(block);
    else anchors.set(position, [block]);
  }
  return anchors;
}

const emptyHistory: readonly VoiceBlock[] = [];

export interface VoiceTranscriptStore {
  getSnapshot(session: string | null): readonly VoiceBlock[];
  subscribe(listener: () => void): () => void;
  update(session: string, update: VoiceBlock): void;
}

export function createVoiceTranscriptStore(): VoiceTranscriptStore {
  const histories = new Map<string, readonly VoiceBlock[]>();
  const listeners = new Set<() => void>();
  const getSnapshot = (session: string | null) => (session === null ? undefined : histories.get(session)) ?? emptyHistory;
  return {
    getSnapshot,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    update(session: string, update: VoiceBlock) {
      const previous = getSnapshot(session);
      const next = updateVoiceTranscript(previous, update);
      if (next === previous) return;
      histories.set(session, next);
      for (const listener of listeners) listener();
    },
  };
}
