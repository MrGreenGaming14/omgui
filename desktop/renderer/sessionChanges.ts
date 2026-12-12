import {createContext, useContext} from 'react';
import type {SessionActivitySnapshot} from '../shared/sessionActivity';
import type {SessionChanges} from '../shared/api';

export type SessionInvalidation = Pick<SessionChanges, 'resync' | 'changed' | 'removed' | 'deltas'>;

interface SessionReads {
  activity(id: string): Promise<SessionActivitySnapshot>;
  invalidateActivity(id: string): void;
  subscribe(listener: (changes: SessionInvalidation) => void): () => void;
}

export const SessionFeed = createContext<SessionReads | null>(null);
export const useSessionFeed = () => useContext(SessionFeed)!;

// Appending assistant text doesn't change controls or the job/agent roster.
export function sessionStateChanged({resync, changed, removed, deltas}: SessionInvalidation, id: string) {
  return resync || removed.includes(id) || (changed.includes(id) && !deltas?.some(delta => delta.session === id));
}

const resync: SessionInvalidation = {resync: true, changed: [], removed: []};
const fallbackIntervalMs = 4_000;

export function createSessionChangeFeed(loadActivity: (id: string) => Promise<SessionActivitySnapshot>) {
  const pending = new Map<string, Promise<SessionActivitySnapshot>>();
  const listeners = new Set<(changes: SessionInvalidation) => void>();
  function publish(changes: SessionInvalidation) {
    // Even a different session can be a delegated child of the pending read.
    pending.clear();
    for (const listener of listeners) listener(changes);
  }
  return {
    // Chat, Agents and Jobs use the same native projection. Never cache a settled read.
    activity(id: string) {
      const existing = pending.get(id);
      if (existing) return existing;
      const read = loadActivity(id).finally(() => {
        if (pending.get(id) === read) pending.delete(id);
      });
      pending.set(id, read);
      return read;
    },
    invalidateActivity(id: string) {
      pending.delete(id);
    },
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
          const recovered = fallback !== undefined;
          clearInterval(fallback);
          fallback = undefined;
          if (recovered && !changes.resync) publish({...resync, removed: changes.removed});
          else if (changes.resync || changes.changed.length || changes.removed.length) publish(changes);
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
        pending.clear();
      };
    },
  };
}
