import type { SessionRow } from '../shared/api';

export function sessionTitle(row: SessionRow) {
  return row.title.trim() || 'Untitled session';
}

export function groupSessions(rows: SessionRow[], terms: string[], pins: ReadonlySet<string> | null) {
  const projects = new Map<string, SessionRow[]>();
  const pinned: SessionRow[] = [];
  const recent: SessionRow[] = [];
  for (const row of rows) {
    const project = row.project?.trim();
    if (terms.length) {
      const haystack = `${sessionTitle(row)} ${project ?? ''} ${row.harness ?? ''}`.toLocaleLowerCase();
      if (!terms.every(term => haystack.includes(term))) continue;
    }
    if (pins?.has(row.id)) pinned.push(row);
    else if (project) {
      const group = projects.get(project);
      if (group) group.push(row);
      else projects.set(project, [row]);
    } else recent.push(row);
  }
  return {pinned, projects, recent};
}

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
