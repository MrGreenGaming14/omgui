import type { SessionRow } from '../shared/api';

export function sessionTitle(row: SessionRow) {
  return row.title.trim() || 'Untitled session';
}

interface SessionGroups {
  pinned: SessionRow[];
  projects: Map<string, SessionRow[]>;
  recent: SessionRow[];
}

export function groupSessions(rows: SessionRow[], terms: string[], pins: ReadonlySet<string> | null): SessionGroups {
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

export interface SessionSections extends Omit<SessionGroups, 'projects'> {
  projects: {project: string; rows: SessionRow[]; active: boolean; open: boolean}[];
}

export function sessionSections(
  {pinned, projects, recent}: SessionGroups,
  searching: boolean,
  expanded: ReadonlyMap<string, boolean>,
  selection: string | null,
): SessionSections {
  return {
    pinned,
    projects: Array.from(projects, ([project, rows]) => {
      const active = rows.some(row => row.id === selection);
      return {project, rows, active, open: searching || (expanded.get(project) ?? active)};
    }),
    recent,
  };
}

export function previousVisibleSession({pinned, projects, recent}: SessionSections, selection: string | null) {
  let last: string | undefined;
  function previousIn(rows: SessionRow[]) {
    const index = rows.findIndex(row => row.id === selection);
    const previous = index > 0 ? rows[index - 1].id : index === 0 ? last : undefined;
    if (rows.length) last = rows[rows.length - 1].id;
    return previous;
  }

  const beforePin = previousIn(pinned);
  if (beforePin !== undefined) return beforePin;
  for (const {open, rows} of projects) {
    if (!open) continue;
    const beforeProjectSession = previousIn(rows);
    if (beforeProjectSession !== undefined) return beforeProjectSession;
  }
  const beforeRecent = previousIn(recent);
  // Wrap from the first row or when the current session is hidden.
  return beforeRecent ?? (last !== selection ? last : undefined);
}

export type HistoryState =
  | { status: 'loading' }
  | { status: 'ready'; rows: SessionRow[] }
  | { status: 'error'; detail: string; rows?: SessionRow[] };

export function createSessionHistoryLoader(
  listSessions: () => Promise<SessionRow[]>,
  publish: (state: HistoryState) => void,
) {
  let generation = 0;
  let rows: SessionRow[] | undefined;
  let selection: string | null = null;
  let failure: string | undefined;

  function publishRows(current: SessionRow[]) {
    publish(failure === undefined ? {status: 'ready', rows: current} : {status: 'error', detail: failure, rows: current});
  }

  function markSeen(id: string | null) {
    selection = id;
    if (id === null || !rows?.some(row => row.id === id && row.done)) return;
    rows = rows.map(row => row.id === id ? {...row, done: false} : row);
    publishRows(rows);
  }

  function remove(id: string) {
    generation++;
    if (!rows?.some(row => row.id === id)) return;
    rows = rows.filter(row => row.id !== id);
    publishRows(rows);
  }

  async function refresh({background = false} = {}) {
    const request = ++generation;
    if (!background) publish({status: 'loading'});

    try {
      let next = await listSessions();
      if (request !== generation) return;
      if (rows && (next.some(row => row.bound) || rows.some(row => row.working || row.done))) {
        const previous = new Map(rows.map(row => [row.id, row]));
        for (let index = 0, copied = false; index < next.length; index++) {
          const row = next[index];
          const before = previous.get(row.id);
          // A short turn may end before a history read sees its running state.
          if (row.id === selection || !row.bound || row.working || !before ||
              !(before.done || before.working || row.updated > before.updated)) continue;
          if (!copied) {
            next = next.slice();
            copied = true;
          }
          next[index] = {...row, done: true};
        }
      }
      rows = next;
      failure = undefined;
      publishRows(rows);
    } catch (error) {
      if (request === generation) {
        failure = error instanceof Error ? error.message : '';
        if (rows) publishRows(rows);
        else publish({status: 'error', detail: failure});
      }
    }
  }

  function cancel() {
    // The IPC call can't be aborted, but must not publish after cleanup.
    generation++;
  }

  return { refresh, cancel, markSeen, remove };
}
