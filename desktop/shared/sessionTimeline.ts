export interface ActivityRow {
  id: string;
  kind: 'turn' | 'model' | 'call' | 'job' | 'decision' | 'error' | 'compaction';
  turn?: string;
  parent?: string;
  chat?: string;
  ancestors: string[];
  label: string;
  status?: string;
  started?: number;
  ended?: number;
  durationMs?: number;
  detail?: string;
  covers?: string[];
  context?: {used?: number; window?: number; estimated?: boolean};
  usageGroup?: string;
  usage?: {mode: 'step' | 'cumulative'; input?: number; output?: number; total?: number; cacheRead?: number; cacheWrite?: number};
}

export interface TimelineUpdate {
  revision: string;
  reset: boolean;
  rows: ActivityRow[];
  removed: string[];
  live: boolean;
  harness: string;
}

export function compareActivityIds(a: string, b: string): number {
  return a.length - b.length || (a < b ? -1 : a > b ? 1 : 0);
}

const maxRevision = '18446744073709551615';
export function isTimelineRevision(value: unknown): value is string {
  return typeof value === 'string' && /^(?:0|[1-9][0-9]{0,19})$/.test(value)
    && compareActivityIds(value, maxRevision) <= 0;
}

function id(value: unknown): value is string { return value !== '0' && isTimelineRevision(value); }
function ids(value: unknown): value is string[] { return Array.isArray(value) && value.every(id); }
function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}
function optionalId(value: unknown): value is string | undefined { return value === undefined || id(value); }
function optionalString(value: unknown): value is string | undefined { return value === undefined || typeof value === 'string'; }
function optionalInteger(value: unknown, min = Number.MIN_SAFE_INTEGER): boolean {
  return value === undefined || (typeof value === 'number' && value >= min && Number.isSafeInteger(value));
}

const kinds: Record<ActivityRow['kind'], true> = {
  turn: true, model: true, call: true, job: true, decision: true, error: true, compaction: true,
};
function validRow(value: unknown): value is ActivityRow {
  if (!record(value)) return false;
  const {kind, turn, parent, chat, ancestors, label, status, started, ended, durationMs, detail, covers, context, usage, usageGroup} = value;
  return id(value.id) && typeof kind === 'string' && Object.hasOwn(kinds, kind)
    && optionalId(turn) && optionalId(parent) && optionalId(chat) && ids(ancestors)
    && typeof label === 'string' && optionalString(status) && optionalString(detail)
    && optionalInteger(started) && optionalInteger(ended) && optionalInteger(durationMs, 0)
    && (covers === undefined || ids(covers))
    && optionalString(usageGroup)
    && (context === undefined || (record(context) && optionalInteger(context.used, 0) && optionalInteger(context.window, 1)
      && (context.estimated === undefined || typeof context.estimated === 'boolean')))
    && (usage === undefined || (record(usage) && (usage.mode === 'step' || usage.mode === 'cumulative')
      && optionalInteger(usage.input, 0) && optionalInteger(usage.output, 0) && optionalInteger(usage.total, 0)
      && optionalInteger(usage.cacheRead, 0) && optionalInteger(usage.cacheWrite, 0)));
}

export function parseTimelineUpdate(json: string): TimelineUpdate {
  const value: unknown = JSON.parse(json);
  if (!record(value)) throw new TypeError('Invalid Session Activity update');
  const {revision, reset, rows, removed, live, harness} = value;
  if (!isTimelineRevision(revision) || typeof reset !== 'boolean' || typeof live !== 'boolean' || typeof harness !== 'string'
    || !Array.isArray(rows) || !rows.every(validRow) || !ids(removed)) {
    throw new TypeError('Invalid Session Activity update');
  }
  return {revision, reset, rows, removed, live, harness};
}
