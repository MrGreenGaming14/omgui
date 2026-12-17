import {errorMessage} from '../../../app/shared/errorMessage';
import {useEffect, useState, useSyncExternalStore} from 'react';
import {BAR_PLACE_LABELS} from './profilesModel';
import type {BarEditInput, CreateProfileInput, ProfileBar, ProfileButton, ProfileLayout, ProfilesSnapshot, SaveButtonInput} from '../shared/profiles';

type ProfilesState = {snapshot?: ProfilesSnapshot; error?: string; loading: boolean; busy: boolean};

interface ProfilesStore {
  subscribe(listener: () => void): () => void;
  getState(): ProfilesState;
  refresh(): Promise<void>;
  edit<T>(work: () => Promise<T>, expectedSlug?: string): Promise<T>;
  set(snapshot: ProfilesSnapshot): void;
}

export function createProfilesStore(read: () => Promise<ProfilesSnapshot>): ProfilesStore {
  const listeners = new Set<() => void>();
  let state: ProfilesState = {loading: false, busy: false};
  let generation = 0;

  function publish(changes: Partial<ProfilesState>) {
    state = {...state, ...changes};
    for (const listener of listeners) listener();
  }

  function set(snapshot: ProfilesSnapshot) {
    generation++;
    publish({snapshot, loading: false, error: undefined});
  }

  return {
    subscribe(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    getState: () => state,
    async refresh() {
      const request = ++generation;
      if (!state.loading) publish({loading: true});
      try {
        const snapshot = await read();
        if (request === generation) set(snapshot);
      } catch (error) {
        if (request === generation) {
          publish({error: errorMessage(error), loading: false});
        }
      }
    },
    set,
    async edit(work, expectedSlug) {
      if (state.busy) throw new Error('Another profile action is in progress. Try again when it finishes.');
      if (expectedSlug !== undefined && expectedSlug !== state.snapshot?.activeSlug) {
        throw new Error('The active profile changed. Review the current profile before trying again.');
      }
      publish({busy: true});
      try {
        return await work();
      } finally {
        publish({busy: false});
      }
    },
  };
}

let shared: ProfilesStore | undefined;

function profilesStore(): ProfilesStore {
  return shared ??= createProfilesStore(() => window.omgui.profilesSnapshot());
}

export function useProfiles(): ProfilesState {
  const store = profilesStore();
  return useSyncExternalStore(store.subscribe, store.getState);
}

export function refreshProfiles() {
  return profilesStore().refresh();
}

export function editProfile<T>(work: () => Promise<T>) {
  return profilesStore().edit(work);
}

export async function activateProfile(slug: string, currentLayout: () => ProfileLayout | undefined) {
  const store = profilesStore();
  if (store.getState().snapshot?.activeSlug === slug) return;
  const outgoing = currentLayout();
  if (outgoing) await window.omgui.profilesSaveLayout(outgoing);
  const next = await window.omgui.profilesSwitch(slug);
  store.set(next);
  return next;
}

export function useProfileManagement() {
  const state = useProfiles();
  const [error, setError] = useState<string>();
  const [notice, setNotice] = useState<string>();

  useEffect(() => {
    void profilesStore().refresh();
  }, []);

  async function mutate(work: (commit: ProfilesStore['set']) => Promise<string | undefined>) {
    setError(undefined);
    setNotice(undefined);
    try {
      const store = profilesStore();
      setNotice(await store.edit(() => work(store.set), state.snapshot?.activeSlug));
    } catch (cause) {
      setError(errorMessage(cause));
    }
  }

  function createProfile(input: CreateProfileInput, created: (slug: string) => void | Promise<void>) {
    return mutate(async commit => {
      const result = await window.omgui.profilesCreate(input);
      commit(result.snapshot);
      await created(result.createdSlug);
      return `Created profile ${result.createdSlug}${input.chatFirstPreview ? ' — select Switch to try it' : ''}.`;
    });
  }

  return {...state, refresh: refreshProfiles, error: error ?? state.error, notice, setError, mutate, createProfile};
}

export function useProfileEditor() {
  const {mutate, ...state} = useProfileManagement();

  function saveButton(input: SaveButtonInput, saved: (button: ProfileButton, bars: ProfileBar[]) => void) {
    return mutate(async commit => {
      const next = await window.omgui.profilesSaveButton(input);
      commit(next);
      const button = next.active?.buttons.find(candidate => candidate.id === input.button.id);
      if (button && next.active) saved(button, next.active.bars);
      return `Saved button “${input.button.label}”.`;
    });
  }

  function deleteButton(id: string, deleted: () => void) {
    return mutate(async commit => {
      commit(await window.omgui.profilesDeleteButton(id));
      deleted();
      return `Deleted button “${id}”.`;
    });
  }

  function editBar(input: BarEditInput, edited?: () => void) {
    return mutate(async commit => {
      commit(await window.omgui.profilesSaveBar(input));
      edited?.();
      switch (input.kind) {
        case 'add': return `Added bar “${input.id}”.`;
        case 'move': return `Moved bar “${input.id}” to ${BAR_PLACE_LABELS[input.place]}.`;
        case 'remove': return `Removed bar “${input.id}”.`;
      }
    });
  }

  return {...state, saveButton, deleteButton, editBar};
}
