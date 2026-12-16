import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {Catalog, Check} from './catalog.ts';
import type {Timing} from './result-state.ts';
import type {Result} from './run.ts';
import {planShards, readShardReport, selectRuntimeChecks} from './shards.ts';

function check(id: string, tier: Check['tier'] = 'runtime', group?: string): Check {
  return {id, feature: 'example', tier, file: `desktop/features/example/verify/${id}.${tier}.mjs`, group};
}

function timing(check: Check, durationMs: number, id = check.id, size = 1): Timing {
  return {tier: check.tier, file: check.file, platform: process.platform, executed: true, durationMs,
    batch: {id, size, durationMs}};
}

function result(check: Check, status: Result['status']): Result {
  return {...check, ...timing(check, 2), status, executed: status !== 'skipped', stale: false, metrics: [],
    finishedAt: '2026-01-01T00:00:00.000Z'};
}

test('resolves only the requested scenarios in catalog order and rejects invalid matrix input', () => {
  const first = check('first');
  const second = check('second', 'lifecycle');
  const linuxOnly = {...check('linux-only'), platforms: ['linux']};
  const unit = check('unit', 'unit');
  const catalog: Catalog = {
    checks: [first, second, linuxOnly, unit], features: ['example'], dependencies: {}, graph: {reverse: new Map(), dependencies: {}},
  };
  assert.deepEqual(selectRuntimeChecks(catalog, ` ${second.file}   ${first.file} `, 'win32'), [first, second]);
  assert.throws(() => selectRuntimeChecks(catalog, '', 'win32'), /RUNTIME_FILES/);
  assert.throws(() => selectRuntimeChecks(catalog, `${first.file} ${first.file}`, 'win32'), /Duplicate/);
  assert.throws(() => selectRuntimeChecks(catalog, `${first.file} ${linuxOnly.file}`, 'win32'), /linux-only/);
  assert.throws(() => selectRuntimeChecks(catalog, `${first.file} ${unit.file}`, 'linux'), /unit\.unit/);
  assert.throws(() => selectRuntimeChecks(catalog, `${first.file} missing.mjs`, 'linux'), /missing\.mjs/);
});

test('measured LPT schedules each whole batch once and balances different-length scenarios', () => {
  const a = check('a', 'runtime', 'shared');
  const b = check('b', 'runtime', 'shared');
  const c = check('c');
  const d = check('d', 'lifecycle');
  const e = check('e');
  const f = check('f', 'lifecycle', 'shared');
  const g = check('g');
  const checks = [a, b, c, d, e, f, g];
  const history = {a: timing(a, 12_000, 'group', 2), b: timing(b, 12_000, 'group', 2), c: timing(c, 11_000),
    d: timing(d, 10_000), e: timing(e, 9_000), f: timing(f, 4_000), g: timing(g, 3_000)};
  const plan = planShards(checks, history, new Set(), 'linux', 4);
  assert.deepEqual(plan.shards.map(({checks}) => checks), [[a, b, e, f], [c, d, g]]);
  assert.deepEqual(plan.shards.map(({estimatedMs}) => estimatedMs), [25_000, 24_000]);
  assert.equal(plan.hits, 6);
  assert.equal(plan.estimatedWallMs, 25_000);
  const serial = planShards(checks, history, new Set(), 'win32', 16);
  assert.deepEqual(serial.shards.map(({checks}) => checks), [[a, b, c, d, e, f, g]]);
  assert.equal(serial.estimatedWallMs, 49_000);
});

test('cold estimates budget workers and keep observation isolated from its original group', () => {
  const a = check('a', 'runtime', 'shared');
  const b = check('b', 'runtime', 'shared');
  const standalone = check('standalone');
  const cold = planShards([a, standalone], {}, new Set(), 'linux', 16);
  assert.equal(cold.misses, 2);
  assert.ok(cold.estimatedWallMs > 0);
  assert.deepEqual(cold.shards.map(({checks}) => checks), [[a, standalone]]);
  const larger = Array.from({length: 16}, (_, index) => check(`cold-${index}`));
  for (const [cpus, workers] of [[1, 1], [2, 1], [3, 1], [4, 2], [6, 3]]) {
    assert.equal(planShards(larger, {}, new Set(), 'linux', cpus).shards.length, workers);
  }
  const scaled = planShards(larger, {}, new Set(), 'linux', 16);
  assert.equal(scaled.shards.length, 4);
  assert.deepEqual(scaled.shards.flatMap(shard => shard.checks.map(check => check.id)).sort(), larger.map(check => check.id).sort());
  const staleGroup = {a: timing(a, 8_000, 'old', 2), b: timing(b, 8_000, 'old', 2)};
  const traced = planShards([a, b], staleGroup, new Set([a.id]), 'linux', 4);
  assert.equal(traced.hits, 0);
  assert.deepEqual(traced.shards.map(({checks, batches}) => ({checks, batches})), [
    {checks: [a], batches: 1}, {checks: [b], batches: 1},
  ]);
});

test('worker reports retain scenario failures and cannot omit, duplicate or substitute checks', () => {
  const a = check('a', 'runtime', 'shared');
  const b = check('b', 'runtime', 'shared');
  const failure = {...result(a, 'failed'), message: 'Scenario assertion failed', output: 'Electron diagnostic'};
  const skipped = {...result(b, 'skipped'), message: 'Earlier check failed in this group'};
  const input = JSON.stringify({results: [failure, skipped]});
  assert.deepEqual(readShardReport(input, [a, b], false).results, JSON.parse(input).results);
  assert.throws(() => readShardReport(JSON.stringify({results: [failure]}), [a, b], false), /Missing verification results: b/);
  assert.throws(() => readShardReport(JSON.stringify({results: [failure, failure]}), [a, b], false), /duplicate/);
  assert.throws(() => readShardReport(JSON.stringify({results: [failure, {...skipped, file: a.file}]}), [a, b], false), /Unexpected/);
  assert.throws(() => readShardReport(input, [a, b], true), /observation audit/);
});
