import type {UpdatesApi, UpdatesOverview} from '../shared/updates';

interface State {
  overview: UpdatesOverview | null;
  pending: string | null;
  error: string | null;
}

export function createUpdatesStore(getApi: () => UpdatesApi) {
  let state: State = {overview: null, pending: null, error: null};
  const listeners = new Set<() => void>();
  let timer: number | NodeJS.Timeout | undefined;
  let nextCheck = 0;

  function publish(changes: Partial<State>) {
    state = {...state, ...changes};
    for (const listener of listeners) listener();
  }

  function schedule() {
    clearTimeout(timer);
    if (!state.overview || state.pending || listeners.size === 0) return;
    timer = setTimeout(() => { void check(); }, Math.max(0, nextCheck - Date.now()));
  }

  async function run(label: string, operation: (api: UpdatesApi) => Promise<UpdatesOverview | null>) {
    if (state.pending) return;
    clearTimeout(timer);
    publish({pending: label, error: null});
    try {
      const overview = await operation(getApi());
      if (overview) publish({overview});
    } catch (error) {
      publish({error: error instanceof Error ? error.message : 'Unexpected updater error'});
    } finally {
      publish({pending: null});
      schedule();
    }
  }

  async function check() {
    return run('Checking for updates…', async api => {
      let interval = state.overview?.checkIntervalSecs;
      try {
        if (!state.overview) {
          const cached = await api.updatesOverview();
          interval = cached.checkIntervalSecs;
          publish({overview: cached});
        }
        const result = await api.updatesCheck();
        interval = result.checkIntervalSecs;
        return result;
      } finally {
        // Set the deadline even when feeds fail; a disconnected desktop must not retry in a loop.
        nextCheck = Date.now() + (interval ?? 21_600) * 1_000;
      }
    });
  }

  return {
    getSnapshot: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      if (listeners.size === 1) {
        if (!state.overview) void check();
        else schedule();
      }
      return () => {
        listeners.delete(listener);
        if (listeners.size === 0) clearTimeout(timer);
      };
    },
    check,
    run,
  };
}
