import {useSyncExternalStore} from 'react';
import type {ProfilesSnapshot} from '../shared/profiles';

export type ProfilesState = {snapshot?: ProfilesSnapshot; error?: string; loading: boolean};

export interface ProfilesStore {
  subscribe(listener: () => void): () => void;
  getState(): ProfilesState;
  /** Rereads the active profile; a reply older than the latest write is dropped. */
  refresh(): Promise<void>;
  /** Publishes the snapshot a profile edit returned. */
  set(snapshot: ProfilesSnapshot): void;
}

export function createProfilesStore(read: () => Promise<ProfilesSnapshot>): ProfilesStore {
  const listeners = new Set<() => void>();
  let state: ProfilesState = {loading: false};
  let generation = 0;
  let pending = 0;

  function publish(next: ProfilesState) {
    state = next;
    for (const listener of listeners) listener();
  }

  return {
    subscribe(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    getState: () => state,
    async refresh() {
      const request = ++generation;
      pending++;
      if (!state.loading) publish({...state, loading: true});
      try {
        const snapshot = await read();
        if (request === generation) publish({snapshot, loading: pending > 1});
      } catch (error) {
        if (request === generation) {
          publish({...state, error: error instanceof Error && error.message ? error.message : String(error), loading: pending > 1});
        }
      } finally {
        pending--;
        if (!pending && state.loading) publish({...state, loading: false});
      }
    },
    set(snapshot) {
      generation++;
      publish({snapshot, loading: state.loading});
    },
  };
}

let shared: ProfilesStore | undefined;

/** The renderer's one profile snapshot, shared by the Profiles and Buttons tiles and the button bars. */
export function profilesStore(): ProfilesStore {
  return shared ??= createProfilesStore(() => window.omgui.profilesSnapshot());
}

export function useProfiles(): ProfilesState {
  const store = profilesStore();
  return useSyncExternalStore(store.subscribe, store.getState);
}
