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
  let activated = false;

  function publish(changes: Partial<State>) {
    state = {...state, ...changes};
    for (const listener of listeners) listener();
  }

  function schedule() {
    clearTimeout(timer);
    timer = undefined;
    if (!activated || !state.overview || state.pending || listeners.size === 0) return;
    timer = setTimeout(() => { timer = undefined; void check(); }, Math.max(0, nextCheck - Date.now()));
  }

  async function run(label: string, operation: (api: UpdatesApi) => Promise<UpdatesOverview | null>) {
    activated = true;
    if (state.pending) return;
    clearTimeout(timer);
    timer = undefined;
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

  function activate() {
    activated = true;
    if (state.overview) schedule();
    else if (!state.pending) void check();
  }

  return {
    getSnapshot: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      if (activated && state.overview) schedule();
      return () => {
        listeners.delete(listener);
        if (listeners.size === 0) {
          clearTimeout(timer);
          timer = undefined;
        }
      };
    },
    activate,
    check,
    run,
  };
}
