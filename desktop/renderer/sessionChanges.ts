import type {SessionChanges} from '../shared/api';

export type SessionInvalidation = Pick<SessionChanges, 'resync' | 'changed' | 'removed' | 'deltas'>;

// A mixed batch can contain text for one session and metadata for another.
// The native feed omits deltas for any session with a structural change.
export function affectsSessionList({resync, removed, changed, deltas}: SessionInvalidation) {
  return resync || removed.length > 0 || changed.some(id => !deltas?.some(delta => delta.session === id));
}

export interface SessionChangeFeed {
  subscribe(listener: (changes: SessionInvalidation) => void): () => void;
  publish(changes: SessionInvalidation): void;
  resync(): void;
  connect(watch: (listener: (changes: SessionChanges | null) => void) => () => void): () => void;
}

const resync: SessionInvalidation = {resync: true, changed: [], removed: []};
const fallbackIntervalMs = 4_000;

export function createSessionChangeFeed(): SessionChangeFeed {
  const listeners = new Set<(changes: SessionInvalidation) => void>();
  function publish(changes: SessionInvalidation) {
    for (const listener of listeners) listener(changes);
  }
  return {
    subscribe(listener: (changes: SessionInvalidation) => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    publish,
    resync: () => publish(resync),
    connect(watch: (listener: (changes: SessionChanges | null) => void) => () => void) {
      let fallback: ReturnType<typeof setInterval> | undefined;
      function receive(changes: SessionChanges | null) {
        if (changes) {
          clearInterval(fallback);
          fallback = undefined;
          if (changes.resync || changes.changed.length || changes.removed.length) publish(changes);
        } else if (fallback === undefined) {
          fallback = setInterval(() => publish(resync), fallbackIntervalMs);
          publish(resync);
        }
      }
      let unsubscribe: (() => void) | undefined;
      try {
        unsubscribe = watch(receive);
      } catch {
        receive(null);
      }
      return () => {
        unsubscribe?.();
        clearInterval(fallback);
      };
    },
  };
}
