import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ActivityRow} from '../shared/sessionTimeline';
import {compareActivityMetric, resolveComparisonSessions, summarizeActivity} from './sessionTimelineMetrics';

function row(id: number, kind: ActivityRow['kind'], patch: Partial<ActivityRow> = {}): ActivityRow {
  return {id: String(id), kind, ancestors: [], label: kind, ...patch};
}

const observed = (value: number) => ({coverage: 'observed', value});
const partial = (value: number) => ({coverage: 'partial', value});
const unreported = {coverage: 'unreported'};

test('wall time spans complete turn intervals, not overlapping steps or unfinished turns', () => {
  const {session, turns} = summarizeActivity([
    row(1, 'turn', {status: 'done', started: 100, ended: 160}),
    row(2, 'call', {turn: '1', started: 110, ended: 145}),
    row(3, 'call', {turn: '1', started: 120, ended: 155}),
    row(4, 'turn', {status: 'done', started: 150, ended: 170}),
    row(5, 'model', {turn: '4', durationMs: 3}),
    row(6, 'turn', {status: 'running', started: 175}),
    row(7, 'call', {turn: '6', started: 177}),
    row(8, 'turn', {status: 'done', durationMs: 12}),
  ], 'codex');

  assert.deepEqual(turns.get('1')?.wallMs, observed(60));
  assert.deepEqual(turns.get('1')?.stepMs, observed(70));
  assert.deepEqual(turns.get('6')?.wallMs, unreported);
  assert.deepEqual(turns.get('6')?.stepMs, unreported);
  assert.deepEqual(turns.get('8')?.wallMs, partial(12));
  assert.deepEqual(session.wallMs, partial(70));
  assert.deepEqual(session.stepMs, partial(73));
  assert.deepEqual(session.turns, observed(4));
});

test('turn aggregates supersede model steps without combining fields from different scopes', () => {
  const {session, turns} = summarizeActivity([
    row(1, 'turn', {usage: {mode: 'step', input: 0, total: 11}}),
    row(2, 'model', {turn: '1', usage: {mode: 'step', input: 9, output: 11, total: 20}}),
    row(3, 'turn', {usage: {mode: 'cumulative', input: 7, output: 3, total: 10}}),
    row(4, 'model', {turn: '3', usage: {mode: 'cumulative', input: 7, output: 3, total: 10}}),
    row(5, 'turn'),
    row(6, 'model', {turn: '5', usage: {mode: 'step', input: 1, output: 2, total: 3}}),
    row(7, 'model', {turn: '5', usage: {mode: 'step', input: 2, output: 3, total: 5}}),
    row(8, 'model', {usage: {mode: 'step', input: 2, output: 1, total: 3}}),
  ], 'omp');

  assert.deepEqual(turns.get('1')?.inputTokens, observed(0));
  assert.deepEqual(turns.get('1')?.outputTokens, unreported);
  assert.deepEqual(turns.get('3')?.tokens, observed(10));
  assert.deepEqual(turns.get('5')?.tokens, observed(8));
  assert.deepEqual(session.tokens, observed(32));
  assert.deepEqual(session.inputTokens, observed(12));
  assert.deepEqual(session.outputTokens, partial(9));
  assert.deepEqual(session.cacheReadTokens, unreported);
});

test('same-message usage is coalesced and cumulative observations replace older readings', () => {
  const {session} = summarizeActivity([
    row(1, 'turn'),
    row(10, 'model', {turn: '1', usageGroup: 'message-b', usage: {mode: 'cumulative', total: 0}}),
    row(2, 'model', {turn: '1', usageGroup: 'message-a', usage: {mode: 'step', total: 7}}),
    row(3, 'model', {turn: '1', usageGroup: 'message-a', usage: {mode: 'step', total: 7}}),
    row(5, 'model', {turn: '1', usageGroup: 'message-a'}),
    row(7, 'model', {turn: '1', usageGroup: 'message-b', usage: {mode: 'cumulative', total: 8, output: 3}}),
    row(6, 'model', {turn: '1', usageGroup: 'message-b', usage: {mode: 'step', total: 5}}),
    row(11, 'model', {turn: '1', usageGroup: 'message-b', usage: {mode: 'step', total: 8}}),
    row(12, 'model', {turn: '1', usageGroup: 'message-c', usage: {mode: 'cumulative', total: 2}}),
  ], 'omp');

  assert.deepEqual(session.tokens, observed(9));
  assert.deepEqual(session.outputTokens, unreported);
});

test('partial usage propagates from missing messages, missing turns, and active turns', () => {
  const {session, turns} = summarizeActivity([
    row(1, 'turn'),
    row(2, 'model', {turn: '1', usageGroup: 'message-a', usage: {mode: 'step', input: 0, total: 0}}),
    row(3, 'model', {turn: '1', usageGroup: 'message-b', usage: {mode: 'step', input: 2}}),
    row(4, 'turn'),
    row(5, 'turn', {status: 'waiting', usage: {mode: 'cumulative', total: 3}}),
  ], 'omp');

  assert.deepEqual(turns.get('1')?.inputTokens, observed(2));
  assert.deepEqual(turns.get('1')?.tokens, partial(0));
  assert.deepEqual(turns.get('4')?.tokens, unreported);
  assert.deepEqual(turns.get('5')?.tokens, partial(3));
  assert.deepEqual(session.tokens, partial(3));
  assert.deepEqual(session.inputTokens, partial(2));
});

test('legitimate zero elapsed and token counters are distinct from unreported metrics', () => {
  const {session} = summarizeActivity([
    row(1, 'turn', {status: 'done', started: 0, ended: 0}),
    row(2, 'model', {turn: '1', durationMs: 0, usage: {mode: 'step', input: 0, output: 0, total: 0, cacheRead: 0}}),
  ], 'omp');

  assert.deepEqual(session.wallMs, observed(0));
  assert.deepEqual(session.stepMs, observed(0));
  assert.deepEqual(session.tokens, observed(0));
  assert.deepEqual(session.cacheReadTokens, observed(0));
  assert.deepEqual(session.cacheWriteTokens, unreported);
  assert.deepEqual(session.compactions, unreported);
});

test('session and turn counts use explicit links, terminal call outcomes, and exclude delegated work', () => {
  const {session, turns} = summarizeActivity([
    row(1, 'compaction', {covers: ['2']}),
    row(2, 'turn', {started: 10, ended: 30}),
    row(3, 'call', {turn: '2', status: 'done', durationMs: 0, usage: {mode: 'step', total: 50}}),
    row(4, 'call', {turn: '2', status: 'error', durationMs: 2}),
    row(5, 'call', {turn: '2', status: 'running'}),
    row(6, 'job', {turn: '2', parent: '3', durationMs: 100, usage: {mode: 'step', total: 9}}),
    row(7, 'turn', {parent: '6', ancestors: ['6', '3', '2'], started: 5, ended: 100}),
    row(8, 'model', {turn: '7', ancestors: ['7', '6', '3', '2'], durationMs: 50, usage: {mode: 'step', total: 9}}),
    row(9, 'call', {turn: '7', parent: '6', status: 'error'}),
    row(10, 'compaction', {turn: '7', ancestors: ['6']}),
    row(11, 'compaction', {turn: '2'}),
    row(12, 'error', {turn: '2', status: 'error'}),
  ], 'omp');

  assert.deepEqual(session.turns, observed(1));
  assert.deepEqual(session.wallMs, observed(20));
  assert.deepEqual(session.calls, observed(3));
  assert.deepEqual(session.failures, partial(1));
  assert.deepEqual(session.stepMs, partial(2));
  assert.deepEqual(session.compactions, observed(2));
  assert.deepEqual(session.tokens, unreported);
  assert.deepEqual(turns.get('2')?.compactions, observed(1));
});

test('call outcomes, absent usage, and absent harness coverage are not zeroed', () => {
  const incomplete = summarizeActivity([row(1, 'turn'), row(2, 'call', {turn: '1'})], 'acp');
  const successful = summarizeActivity([row(1, 'turn'), row(2, 'call', {turn: '1', status: 'done'})], 'acp');
  const empty = summarizeActivity([row(1, 'turn')], 'acp');
  assert.deepEqual(incomplete.session.calls, observed(1));
  assert.deepEqual(incomplete.session.failures, unreported);
  assert.deepEqual(successful.session.failures, observed(0));
  assert.deepEqual(empty.session.calls, unreported);
  assert.deepEqual(empty.session.tokens, unreported);
});

function comparisonSample(harness: string, wall: number, tokens: number, hasUsageGap = false) {
  return summarizeActivity([
    row(1, 'turn', {started: 0, ended: wall, usage: {mode: 'step', total: tokens}}),
    ...(hasUsageGap ? [row(2, 'model')] : []),
  ], harness);
}

test('canonical metrics compare across harnesses with a changeable explicit baseline', () => {
  const omp = comparisonSample('omp', 100, 14);
  const codex = comparisonSample('codex', 200, 35);
  const otherOmp = comparisonSample('omp', 300, 28);

  assert.deepEqual(compareActivityMetric('wallMs', codex, omp), {kind: 'delta', percent: 100});
  assert.deepEqual(compareActivityMetric('wallMs', omp, codex), {kind: 'delta', percent: -50});
  assert.deepEqual(compareActivityMetric('wallMs', otherOmp, codex), {kind: 'delta', percent: 50});
  assert.deepEqual(compareActivityMetric('tokens', codex, omp), {kind: 'accounting'});
  assert.deepEqual(compareActivityMetric('tokens', otherOmp, omp), {kind: 'delta', percent: 100});
  assert.deepEqual(compareActivityMetric('tokens', comparisonSample('opencode', 100, 10), comparisonSample('opencode', 100, 20)), {kind: 'accounting'});
});

test('partial or unreported metrics, zero baselines and missing records have no percentage delta', () => {
  const sample = comparisonSample('omp', 200, 20);
  const zeroBaseline = comparisonSample('omp', 0, 0);
  const partialBaseline = comparisonSample('omp', 100, 10, true);
  assert.deepEqual(compareActivityMetric('wallMs', sample, zeroBaseline), {kind: 'zero-baseline'});
  assert.deepEqual(compareActivityMetric('tokens', sample, zeroBaseline), {kind: 'zero-baseline'});
  assert.deepEqual(compareActivityMetric('wallMs', zeroBaseline, sample), {kind: 'delta', percent: -100});
  assert.deepEqual(compareActivityMetric('tokens', sample, partialBaseline), {kind: 'coverage'});
  assert.deepEqual(compareActivityMetric('tokens', partialBaseline, sample), {kind: 'coverage'});
  assert.deepEqual(compareActivityMetric('cacheWriteTokens', sample, partialBaseline), {kind: 'coverage'});
  assert.deepEqual(compareActivityMetric('wallMs', sample, undefined), {kind: 'unavailable'});
  assert.deepEqual(compareActivityMetric('wallMs', undefined, sample), {kind: 'unavailable'});
});

test('two and three explicit selections retain their slots when a session is removed or access is lost', () => {
  const a = {id: 'a', title: 'First', harness: 'omp'};
  const b = {id: 'b', title: 'Second', harness: 'codex'};
  const c = {id: 'c', title: 'Third', harness: 'omp'};
  assert.deepEqual(resolveComparisonSessions(['a', 'b', null], [c, b, a]), [a, b, undefined]);
  assert.deepEqual(resolveComparisonSessions(['a', 'b', 'c'], [b, a, c]), [a, b, c]);
  assert.deepEqual(resolveComparisonSessions(['a', 'b', 'c'], [a, c]), [a, undefined, c]);
  assert.deepEqual(resolveComparisonSessions([null, 'b', 'c'], [a, c]), [undefined, undefined, c]);
});
