import {createContext, useContext} from 'react';
import {type SessionChanges} from '../app/shared/api';

export type SessionInvalidation = Pick<SessionChanges, 'resync' | 'changed' | 'removed' | 'deltas'>;

export type StateChange = Omit<SessionInvalidation, 'deltas'>;
interface SessionReads {
  subscribe(listener: (changes: StateChange) => void, id?: string): () => void;
  subscribeMessages(listener: (changes: SessionInvalidation) => void): () => void;
}

export const SessionFeed = createContext<SessionReads | null>(null);
export const useSessionChanges = () => useContext(SessionFeed)!.subscribe;
export const useMessageChanges = () => useContext(SessionFeed)!.subscribeMessages;

export function sessionStateChanged({resync, changed, removed}: StateChange, id: string) {
  return resync || changed.includes(id) || removed.includes(id);
}
