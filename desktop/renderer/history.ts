import type { SessionRow } from '../shared/api';

export type HistoryState =
  | { status: 'loading' }
  | { status: 'ready'; rows: SessionRow[] }
  | { status: 'error'; rows?: SessionRow[] };

export function createSessionHistoryLoader(
  listSessions: () => Promise<SessionRow[]>,
  publish: (state: HistoryState) => void,
) {
  let generation = 0;
  let rows: SessionRow[] | undefined;

  async function refresh({background = false} = {}) {
    const request = ++generation;
    if (!background) publish({status: 'loading'});

    try {
      const next = await listSessions();
      if (request !== generation) return;
      rows = next;
      publish({status: 'ready', rows});
    } catch {
      if (request === generation) publish(rows ? {status: 'error', rows} : {status: 'error'});
    }
  }

  function cancel() {
    // The IPC call can't be aborted, but must not publish after cleanup.
    generation++;
  }

  return { refresh, cancel };
}
