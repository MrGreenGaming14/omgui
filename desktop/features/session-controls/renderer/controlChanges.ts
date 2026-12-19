import {client} from './client';
import type {SessionControlSelection} from '../shared/api';

type Listener = (changing: boolean, catalog: boolean) => void;

export function createControlChanges(save: (id: string, selection: SessionControlSelection) => Promise<string | null>) {
  const pending = new Set<string>();
  const listeners = new Map<string, Set<Listener>>();
  return {
    watch(id: string, listener: Listener) {
      let group = listeners.get(id);
      if (!group) listeners.set(id, group = new Set());
      group.add(listener);
      if (pending.has(id)) listener(true, false);
      return () => {
        group.delete(listener);
        if (!group.size) listeners.delete(id);
      };
    },
    async apply(id: string, selection: SessionControlSelection) {
      if (pending.has(id)) throw new Error('Session controls are already changing.');
      pending.add(id);
      listeners.get(id)?.forEach(listener => listener(true, false));
      try {
        return await save(id, selection) ?? undefined;
      } finally {
        pending.delete(id);
        const catalog = selection.kind !== 'effort' && selection.kind !== 'mode';
        listeners.get(id)?.forEach(listener => listener(false, catalog));
      }
    },
  };
}

export const controlChanges = createControlChanges((id, selection) => client().sessionControlsSet(id, selection));
