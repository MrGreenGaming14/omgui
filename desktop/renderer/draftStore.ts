import {emptyDraft, restoreDraft, type Draft} from './promptDraft';

type SessionKey = string | null;
type Snapshot = {draft: Draft; error?: string};
type Listener = () => void;
const emptySnapshot: Snapshot = {draft: emptyDraft};

export interface DraftStore {
  getSnapshot(session: SessionKey): Snapshot;
  subscribe(session: SessionKey, listener: Listener): () => void;
  setDraft(session: SessionKey, draft: Draft): void;
  setError(session: SessionKey, error: string | undefined): void;
  clear(session: string): void;
  take(session: SessionKey, submitted: Draft): void;
  restore(session: SessionKey, submitted: Draft): void;
  moveNewDraft(session: string, initial: Draft, stillHere: boolean): void;
}

export function createDraftStore(): DraftStore {
  const drafts = new Map<SessionKey, Snapshot>();
  const listeners = new Map<SessionKey, Set<Listener>>();
  const getSnapshot = (session: SessionKey) => drafts.get(session) ?? emptySnapshot;

  function replace(session: SessionKey, draft: Draft, error?: string) {
    if (!draft.text && !draft.images.length && !draft.files.length) draft = emptyDraft;
    const previous = getSnapshot(session);
    if (previous.draft === draft && previous.error === error) return false;
    if (draft === emptyDraft && error === undefined) drafts.delete(session);
    else drafts.set(session, {draft, error});
    return true;
  }

  function notify(session: SessionKey) {
    const subscribers = listeners.get(session);
    if (subscribers) for (const listener of subscribers) listener();
  }

  function set(session: SessionKey, draft: Draft, error?: string) {
    if (replace(session, draft, error)) notify(session);
  }

  return {
    getSnapshot,
    subscribe(session, listener) {
      let subscribers = listeners.get(session);
      if (!subscribers) listeners.set(session, subscribers = new Set());
      subscribers.add(listener);
      return () => {
        if (subscribers.delete(listener) && !subscribers.size) listeners.delete(session);
      };
    },
    setDraft(session, draft) {
      set(session, draft, getSnapshot(session).error);
    },
    setError(session, error) {
      set(session, getSnapshot(session).draft, error);
    },
    clear(session) {
      set(session, emptyDraft);
    },
    take(session, submitted) {
      const {draft, error} = getSnapshot(session);
      if (draft === submitted) set(session, emptyDraft, error);
    },
    restore(session, submitted) {
      const {draft, error} = getSnapshot(session);
      set(session, restoreDraft(submitted, draft === emptyDraft ? undefined : draft), error);
    },
    moveNewDraft(session, initial, stillHere) {
      const {draft, error} = getSnapshot(null);
      // If the user navigated away, a newer draft belongs to their next launch.
      if (draft === emptyDraft || (!stillHere && draft !== initial)) return;
      replace(null, emptyDraft, error);
      const changed = replace(session, draft, getSnapshot(session).error);
      notify(null);
      if (changed) notify(session);
    },
  };
}
