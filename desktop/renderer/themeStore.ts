import type {ThemeApi, ThemeEdit, ThemeSnapshot} from '../shared/theme';

type State = {snapshot: ThemeSnapshot | null; error: string | null};

/** One native read at a time. A change during a read schedules a fresh pass rather
 * than publishing the stale result. Keep the last good paint on transient I/O errors. */
export function createThemeStore(api: ThemeApi, dark: () => boolean) {
  let state: State = {snapshot: null, error: null};
  let pending: Promise<void> | undefined;
  let generation = 0;
  const listeners = new Set<() => void>();
  function publish(next: State) {
    state = next;
    for (const listener of listeners) listener();
  }
  async function readLatest() {
    while (true) {
      const started = generation;
      try {
        const next = await api.themeRead(dark(), state.snapshot?.revision);
        if (started !== generation) continue;
        if (next || state.error) publish({snapshot: next ?? state.snapshot, error: null});
      } catch (cause) {
        if (started !== generation) continue;
        const error = cause instanceof Error ? cause.message : String(cause);
        if (state.error !== error) publish({...state, error});
      }
      break;
    }
  }
  function refresh(invalidate = false): Promise<void> {
    if (invalidate) generation++;
    return pending ??= readLatest().finally(() => { pending = undefined; });
  }
  return {
    getSnapshot: () => state,
    subscribe(listener: () => void) { listeners.add(listener); return () => { listeners.delete(listener); }; },
    refresh,
    async edit(action: ThemeEdit) {
      await api.themeEdit(action);
      await refresh(true);
    },
  };
}
