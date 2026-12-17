import {createContext, useContext, useLayoutEffect, useState, useSyncExternalStore} from 'react';
import {useTranscriptChanges} from '../../sessions/renderer/api';
import {createTranscriptStore, type TranscriptRead, type TranscriptStore} from './transcriptModel';

export const SelectedTranscript = createContext<TranscriptStore | null>(null);

export function useLiveTranscript() {
  const store = useContext(SelectedTranscript)!;
  return useSyncExternalStore(store.subscribe, store.getSnapshot);
}

export function useDelegatedTranscript(id: string) {
  const [store] = useState(() => createTranscriptStore(session => window.omgui.transcript(session)));
  return useTranscript(store, id, 0, false);
}

export function useSelectedTranscript({id, revision, sending, layoutOnly}: {
  id: string | null; revision: number; sending: boolean; layoutOnly: boolean;
}) {
  const store = useContext(SelectedTranscript)!;
  const {read, retry} = useTranscript(store, id, revision, sending, layoutOnly ? store.getLayoutSnapshot : store.getSnapshot);
  return {read, retry, outputRate: store.getOutputRate};
}

function useTranscript(store: TranscriptStore, id: string | null, revision: number, sending: boolean,
  snapshot = store.getSnapshot) {
  const subscribe = useTranscriptChanges();
  const selected = useSyncExternalStore(store.subscribe, snapshot);
  useLayoutEffect(() => {
    const unsubscribe = subscribe(store.invalidate);
    return () => {
      unsubscribe();
      store.select(null, 0, false);
    };
  }, [subscribe, store]);
  useLayoutEffect(() => { store.select(id, revision, sending); }, [id, revision, sending, store]);
  const cached = selected.id === id ? undefined : store.getCached(id, revision);
  const read: TranscriptRead = selected.id === id ? selected : cached ? {...cached, revalidating: true} : {id};
  return {read, retry: store.refresh};
}
