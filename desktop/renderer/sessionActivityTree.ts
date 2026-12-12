import type {ActivityRow} from '../shared/sessionTimeline';

export interface TimelineEntry {
  row: ActivityRow;
  turn?: TimelineEntry;
  parent?: TimelineEntry;
  children?: TimelineEntry[];
  index: number;
  depth: number;
  position: number;
  turnNumber?: number;
  siblingCount: number;
}

type ContextReading = ActivityRow & {context: {used: number; window: number; estimated?: boolean}};

function hasContextPair(row: ActivityRow): row is ContextReading {
  return row.context?.used !== undefined && row.context.window !== undefined;
}

export interface ActivityTree {
  entries: readonly TimelineEntry[];
  byId: ReadonlyMap<string, TimelineEntry>;
  context?: ContextReading;
  hasContext: boolean;
  range?: {start: number; span: number};
  running: number;
  failed: number;
  pending: number;
}

/** Input is in canonical ID order. Group by recorded links, never by nearby rows. */
export function buildActivityTree(rows: readonly ActivityRow[]): ActivityTree {
  const byId = new Map<string, TimelineEntry>();
  let hasContext = false;
  let context: ContextReading | undefined;
  let start = Infinity;
  let end = -Infinity;
  let turns = 0;
  let running = 0;
  let failed = 0;
  let pending = 0;
  for (const row of rows) {
    const entry: TimelineEntry = {row, index: -1, depth: 1, position: 1, siblingCount: 1};
    byId.set(row.id, entry);
    if (row.kind === 'turn') entry.turnNumber = ++turns;
    else if (row.status === 'running' || row.status === 'streaming') running++;
    if (row.status === 'error') failed++;
    if (row.kind === 'decision' && row.status === 'waiting') pending++;
    // An open record contributes its start only. Durations alone have no position.
    if (row.started !== undefined && (row.ended === undefined || row.ended >= row.started)) {
      start = Math.min(start, row.started);
      end = Math.max(end, row.ended ?? row.started);
    }
    if (row.context) {
      hasContext = true;
      if (hasContextPair(row)) context = row;
    }
  }

  for (const entry of byId.values()) {
    const {row} = entry;
    const turn = row.turn === undefined || row.kind === 'turn' ? undefined : byId.get(row.turn);
    if (turn?.row.kind === 'turn') entry.turn = turn;
  }

  const roots: TimelineEntry[] = [];
  for (const entry of byId.values()) {
    const {row, turn} = entry;
    const parent = row.parent === undefined || row.kind === 'turn' ? undefined : byId.get(row.parent);
    // An explicit parent must be in the same scope. If the parent is gone,
    // the explicit turn still locates the row without guessing a new parent.
    entry.parent = parent && parent !== entry && (parent === turn
      || (parent.row.kind !== 'turn' && parent.row.turn === row.turn)) ? parent : turn;
    if (entry.parent) (entry.parent.children ??= []).push(entry);
    else roots.push(entry);
  }

  const entries: TimelineEntry[] = [];
  const stack: TimelineEntry[] = [];
  function push(siblings: readonly TimelineEntry[], depth: number) {
    for (let i = siblings.length - 1; i >= 0; i--) {
      const entry = siblings[i];
      entry.depth = depth;
      entry.position = i + 1;
      entry.siblingCount = siblings.length;
      stack.push(entry);
    }
  }
  function flatten() {
    while (stack.length) {
      const entry = stack.pop()!;
      entry.index = entries.length;
      entries.push(entry);
      if (entry.children) push(entry.children, entry.depth + 1);
    }
  }
  push(roots, 1);
  flatten();
  const range = end > start ? {start, span: end - start} : undefined;
  return {entries, byId, context, hasContext, range, running, failed, pending};
}

export const initialVisibleActivityRows = 10;
const maxMountedRows = 100;
const overscan = 3;

export function activityWindow(count: number, first: number, visible: number) {
  const start = Math.max(0, first - overscan);
  return {start, end: Math.min(count, first + visible + overscan, start + maxMountedRows)};
}

/** Keep the same top row on a patch; if it was removed, prefer its next surviving neighbor. */
export function relocateActivityAnchor(previous: ActivityTree, next: ActivityTree, index: number): number {
  if (previous.entries[index]?.row.id === next.entries[index]?.row.id) return index;
  for (let i = index; i < previous.entries.length; i++) {
    const entry = next.byId.get(previous.entries[i].row.id);
    if (entry) return entry.index;
  }
  for (let i = index - 1; i >= 0; i--) {
    const entry = next.byId.get(previous.entries[i].row.id);
    if (entry) return entry.index;
  }
  return 0;
}

export function moveActivityFocus(tree: ActivityTree, current: TimelineEntry, key: string): TimelineEntry | undefined {
  const {entries} = tree;
  switch (key) {
    case 'Home': return entries[0];
    case 'End': return entries.at(-1);
    case 'ArrowUp': return entries[Math.max(0, current.index - 1)];
    case 'ArrowDown': return entries[Math.min(entries.length - 1, current.index + 1)];
    case 'ArrowLeft': return current.parent ?? current;
    case 'ArrowRight': return current.children?.[0] ?? current;
  }
}
