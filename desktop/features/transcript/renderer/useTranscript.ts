import {client} from './client';
import {createContext, createElement, useContext, useLayoutEffect, useState, useSyncExternalStore, type ReactNode} from 'react';
import {useTranscriptChanges} from '../../sessions/renderer/api';
import {createTranscriptStore, type TranscriptStore} from './transcriptModel';
import type {TranscriptRead} from '../shared/api';

const Selection = createContext<TranscriptStore | null>(null);

function useSelection(store: TranscriptStore, id: string | null) {
  const subscribe = useTranscriptChanges();
  useLayoutEffect(() => {
    const unsubscribe = subscribe(store.invalidate);
    return () => {
      unsubscribe();
      store.select(null);
    };
  }, [subscribe, store]);
  useLayoutEffect(() => { store.select(id); }, [id, store]);
}

export function SelectedTranscript({store, id, children}: {store: TranscriptStore; id: string | null; children: ReactNode}) {
  useSelection(store, id);
  return createElement(Selection, {value: store}, children);
}

export function useLiveTranscript() {
  const store = useContext(Selection)!;
  return useSyncExternalStore(store.subscribe, store.getSnapshot);
}

export function useDelegatedTranscript(id: string) {
  const [store] = useState(() => createTranscriptStore(session => client().transcript(session)));
  useSelection(store, id);
  const selected = useSyncExternalStore(store.subscribe, store.getSnapshot);
  return {read: currentRead(store, selected, id), retry: store.refresh};
}

export function useSelectedTranscript(id: string | null) {
  const store = useContext(Selection)!;
  const selected = useSyncExternalStore(store.subscribe, store.getLayoutSnapshot);
  return {read: currentRead(store, selected, id), retry: store.refresh, outputRate: store.getOutputRate};
}

function currentRead(store: TranscriptStore, selected: TranscriptRead, id: string | null): TranscriptRead {
  if (selected.id === id) return selected;
  const cached = store.getCached(id);
  return cached ? {...cached, revalidating: true} : {id};
}
