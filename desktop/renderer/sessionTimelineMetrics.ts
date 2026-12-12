import {compareActivityIds, type ActivityRow} from '../shared/sessionTimeline';

export type ActivityMetric =
  | {readonly coverage: 'unreported'; readonly value?: undefined}
  | {readonly coverage: 'observed' | 'partial'; readonly value: number};

interface TokenMetrics {
  tokens: ActivityMetric;
  inputTokens: ActivityMetric;
  outputTokens: ActivityMetric;
  cacheReadTokens: ActivityMetric;
  cacheWriteTokens: ActivityMetric;
}

export interface ActivityMetrics extends TokenMetrics {
  wallMs: ActivityMetric;
  stepMs: ActivityMetric;
  turns: ActivityMetric;
  calls: ActivityMetric;
  failures: ActivityMetric;
  compactions: ActivityMetric;
}

export interface ActivitySummary {
  harness: string;
  session: ActivityMetrics;
  turns: ReadonlyMap<string, ActivityMetrics>;
}

const unreported: ActivityMetric = {coverage: 'unreported'};
const zero: ActivityMetric = {coverage: 'observed', value: 0};
const one: ActivityMetric = {coverage: 'observed', value: 1};

function recorded(value: number): ActivityMetric {
  return value === 0 ? zero : value === 1 ? one : {coverage: 'observed', value};
}

function covered(value: number, reported: number, expected: number): ActivityMetric {
  return reported === 0 ? unreported : reported < expected ? {coverage: 'partial', value} : recorded(value);
}

function interval(row: ActivityRow): row is ActivityRow & {started: number; ended: number} {
  return row.started !== undefined && row.ended !== undefined && row.ended >= row.started;
}

function openTurn(row: ActivityRow) {
  return row.status === 'running' || row.status === 'waiting';
}

type Usage = NonNullable<ActivityRow['usage']>;
type TokenField = (typeof tokenFields)[number];
const tokenFields = ['total', 'input', 'output', 'cacheRead', 'cacheWrite'] as const;
const metricForField = {
  total: 'tokens', input: 'inputTokens', output: 'outputTokens', cacheRead: 'cacheReadTokens', cacheWrite: 'cacheWriteTokens',
} as const;
const emptyTokens: TokenMetrics = {
  tokens: unreported, inputTokens: unreported, outputTokens: unreported, cacheReadTokens: unreported, cacheWriteTokens: unreported,
};

interface UsageTotals {
  units: number;
  counts: Partial<Record<TokenField, {value: number; complete: number}>>;
}

function usageTotals(): UsageTotals { return {units: 0, counts: {}}; }

function addCounter(total: UsageTotals, field: TokenField, value: number, complete: boolean) {
  const count = total.counts[field] ??= {value: 0, complete: 0};
  count.value += value;
  if (complete) count.complete++;
}

function addReading(total: UsageTotals, usage: Usage | undefined) {
  total.units++;
  if (!usage) return;
  for (const field of tokenFields) {
    const value = usage[field];
    if (value !== undefined) addCounter(total, field, value, true);
  }
}

function tokenMetrics(total: UsageTotals | undefined): TokenMetrics {
  if (!total) return emptyTokens;
  const result = {...emptyTokens};
  for (const field of tokenFields) {
    const count = total.counts[field];
    if (count) result[metricForField[field]] = count.complete === total.units
      ? recorded(count.value) : {coverage: 'partial', value: count.value};
  }
  return result;
}

interface Scope {
  turn?: ActivityRow;
  steps: number;
  timedSteps: number;
  stepMs: number;
  calls: number;
  callOutcomes: number;
  failures: number;
  compactions: number;
  usage?: UsageTotals;
  groups?: Map<string, ActivityRow>;
}

function scope(turn?: ActivityRow): Scope {
  return {turn, steps: 0, timedSteps: 0, stepMs: 0, calls: 0, callOutcomes: 0, failures: 0, compactions: 0};
}

function countStep(scope: Scope, row: ActivityRow) {
  scope.steps++;
  const elapsed = row.durationMs ?? (interval(row) ? row.ended - row.started : undefined);
  if (elapsed !== undefined) {
    scope.timedSteps++;
    scope.stepMs += elapsed;
  }
}

function countCall(scope: Scope, status: ActivityRow['status']) {
  scope.calls++;
  if (status === 'error') scope.failures++;
  if (status === 'done' || status === 'error' || status === 'cancelled') scope.callOutcomes++;
}

function recordModel(scope: Scope, row: ActivityRow) {
  // A turn row is already an aggregate for this turn in either usage mode.
  if (scope.turn?.usage) return;
  if (row.usageGroup === undefined) {
    addReading(scope.usage ??= usageTotals(), row.usage);
    return;
  }
  const groups = scope.groups ??= new Map();
  const previous = groups.get(row.usageGroup);
  if (previous && !row.usage) return;
  if (previous?.usage && row.usage) {
    // A cumulative reading replaces step readings for this native message.
    if (previous.usage.mode !== row.usage.mode && row.usage.mode !== 'cumulative') return;
    if (previous.usage.mode === row.usage.mode && compareActivityIds(row.id, previous.id) <= 0) return;
  }
  groups.set(row.usageGroup, row);
}

function tokensForScope(scope: Scope, session: UsageTotals): TokenMetrics {
  for (const row of scope.groups?.values() ?? []) addReading(scope.usage ??= usageTotals(), row.usage);
  if (scope.turn?.usage) addReading(scope.usage ??= usageTotals(), scope.turn.usage);
  if (scope.usage && scope.turn && openTurn(scope.turn)) scope.usage.units++;
  const metrics = tokenMetrics(scope.usage);
  // A recorded turn with no parent usage is a gap, not a zero-token turn. The
  // unattached scope is expected only if it contains model records.
  if (scope.turn || scope.usage) {
    session.units++;
    for (const field of tokenFields) {
      const metric = metrics[metricForField[field]];
      if (metric.value !== undefined) addCounter(session, field, metric.value, metric.coverage === 'observed');
    }
  }
  return metrics;
}

// A lack of canonical call rows is meaningful for the audited call adapters.
// ACP's token domain is agent-specific; OpenCode's may vary by provider.
const harnessAccounting: Partial<Record<string, {comparableTokens?: true}>> = {
  omp: {comparableTokens: true}, 'claude-code': {comparableTokens: true}, codex: {comparableTokens: true},
  omp2: {}, opencode: {},
};

function scopeMetrics(scope: Scope, harness: string, turns: number, wallMs: ActivityMetric, tokens: TokenMetrics): ActivityMetrics {
  const calls = scope.calls || Object.hasOwn(harnessAccounting, harness) ? recorded(scope.calls) : unreported;
  return {
    ...tokens, wallMs,
    stepMs: covered(scope.stepMs, scope.timedSteps, scope.steps),
    turns: recorded(turns), calls,
    failures: scope.calls ? covered(scope.failures, scope.callOutcomes, scope.calls) : calls,
    compactions: scope.compactions ? recorded(scope.compactions) : unreported,
  };
}

/** Summarize the current canonical projection, never transcript or child-job usage. */
export function summarizeActivity(rows: readonly ActivityRow[], harness: string): ActivitySummary {
  let jobs: Set<string> | undefined;
  for (const row of rows) if (row.kind === 'job') (jobs ??= new Set()).add(row.id);
  function child(row: ActivityRow) {
    return jobs !== undefined && ((row.parent !== undefined && jobs.has(row.parent)) || row.ancestors.some(jobs.has, jobs));
  }

  const scopes = new Map<string, Scope>();
  for (const row of rows) if (row.kind === 'turn' && !child(row)) scopes.set(row.id, scope(row));
  const unattached = scope();
  for (const row of rows) {
    if ((row.kind !== 'model' && row.kind !== 'call' && row.kind !== 'compaction') || child(row)) continue;
    const target = (row.turn === undefined ? undefined : scopes.get(row.turn)) ?? unattached;
    if (row.kind === 'compaction') {
      target.compactions++;
    } else {
      countStep(target, row);
      if (row.kind === 'model') recordModel(target, row);
      else countCall(target, row.status);
    }
  }

  const turns = new Map<string, ActivityMetrics>();
  const sessionUsage = usageTotals();
  tokensForScope(unattached, sessionUsage);
  let first = Infinity;
  let last = -Infinity;
  let timedTurns = 0;
  for (const [id, group] of scopes) {
    const row = group.turn!;
    const active = openTurn(row);
    // A duration without endpoints can describe this turn but cannot extend
    // the session's wall-clock interval.
    let wallMs: ActivityMetric = active || row.durationMs === undefined ? unreported : {coverage: 'partial', value: row.durationMs};
    if (!active && interval(row)) {
      first = Math.min(first, row.started);
      last = Math.max(last, row.ended);
      timedTurns++;
      wallMs = recorded(row.ended - row.started);
    }
    turns.set(id, scopeMetrics(group, harness, 1, wallMs, tokensForScope(group, sessionUsage)));
    unattached.steps += group.steps;
    unattached.timedSteps += group.timedSteps;
    unattached.stepMs += group.stepMs;
    unattached.calls += group.calls;
    unattached.callOutcomes += group.callOutcomes;
    unattached.failures += group.failures;
    unattached.compactions += group.compactions;
  }
  return {
    harness, turns,
    session: scopeMetrics(unattached, harness, turns.size, covered(last - first, timedTurns, turns.size), tokenMetrics(sessionUsage)),
  };
}

export interface ActivityComparisonSession {id: string; title: string; harness: string}
export type ActivityComparisonSelection = readonly [string | null, string | null, string | null];

export function resolveComparisonSessions(selection: ActivityComparisonSelection, sessions: readonly ActivityComparisonSession[]) {
  const find = (id: string | null) => id === null ? undefined : sessions.find(session => session.id === id);
  return [find(selection[0]), find(selection[1]), find(selection[2])] as const;
}

export type ActivityComparison =
  | {kind: 'unavailable' | 'coverage' | 'accounting' | 'zero-baseline'}
  | {kind: 'delta'; percent: number};

const sharedMetrics: Partial<Record<keyof ActivityMetrics, true>> = {wallMs: true, turns: true, calls: true, failures: true};

/** Compare reported journal stats, not underlying task quality or price. */
export function compareActivityMetric(key: keyof ActivityMetrics, sample: ActivitySummary | undefined, baseline: ActivitySummary | undefined): ActivityComparison {
  if (!sample || !baseline) return {kind: 'unavailable'};
  const a = sample.session[key];
  const b = baseline.session[key];
  if (a.coverage !== 'observed' || b.coverage !== 'observed') return {kind: 'coverage'};
  if (!sharedMetrics[key] && (!sample.harness || sample.harness !== baseline.harness ||
    (key !== 'stepMs' && key !== 'compactions' && !harnessAccounting[sample.harness]?.comparableTokens))) return {kind: 'accounting'};
  if (b.value === 0) return {kind: 'zero-baseline'};
  return {kind: 'delta', percent: (a.value - b.value) / b.value * 100};
}
