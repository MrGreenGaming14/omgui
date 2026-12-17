import assert from 'node:assert/strict';
import {availableParallelism} from 'node:os';
import {test} from 'node:test';
import type {Check, Tier} from './catalog.ts';
import {optimize} from './optimize.ts';
import type {Result} from './run.ts';

function check(id: string, tier: Tier, group?: string): Check {
  return {id, feature: 'test', tier, file: `${id}.mjs`, group};
}

function result(check: Check, durationMs: number, batch?: Result['batch']): Result {
  return {...check, status: 'passed', executed: true, durationMs, batch, metrics: [],
    platform: process.platform, stale: false, finishedAt: '2026-01-01T00:00:00.000Z'};
}

test('consolidation keeps tier barriers and explicit scenario order without dropping checks', () => {
  const first = check('z.first', 'runtime', 'first-group');
  const second = check('a.second', 'runtime', 'first-group');
  const later = check('later', 'runtime', 'later-group');
  const slow = check('slow', 'runtime');
  const fast = check('fast', 'runtime');
  const end = check('end', 'lifecycle', 'first-group');
  const unitLong = check('unit.long', 'unit');
  const unitShort = check('unit.short', 'unit');
  const nativeA = check('native.a', 'native');
  const nativeB = check('native.b', 'native');
  const history = {
    [first.id]: result(first, 500, {id: 'first', durationMs: 500, size: 2}),
    [second.id]: result(second, 0, {id: 'first', durationMs: 500, size: 2}),
    [later.id]: result(later, 8000, {id: 'later', durationMs: 8000, size: 1}),
    [slow.id]: result(slow, 4000),
    [fast.id]: result(fast, 100),
    [unitLong.id]: result(unitLong, 2000),
    [unitShort.id]: result(unitShort, 40),
  };
  const selected = [end, first, nativeB, unitShort, later, fast, second, unitLong, nativeA, slow];
  const plan = optimize(selected, history);
  assert.deepEqual(plan.batches, [[unitLong, unitShort], [nativeA, nativeB], [slow], [first, second], [later], [fast], [end]]);
  assert.deepEqual(plan.stages, [[[0]], [[1]], [[2, 3, 4, 5]], [[6]]]);
  assert.deepEqual(plan.launches, {unbatched: 10, planned: 7, saved: 3});
  assert.deepEqual(optimize(selected, history), plan);
});

test('observation isolates exactly the selected checks while retaining the other batches', () => {
  const first = check('z.first', 'runtime', 'shared');
  const traced = check('traced', 'runtime', 'shared');
  const third = check('a.third', 'runtime', 'shared');
  const unitA = check('unit.a', 'unit');
  const unitB = check('unit.b', 'unit');
  const unitTraced = check('unit.traced', 'unit');
  const plan = optimize([first, traced, third, unitA, unitTraced, unitB], {}, new Set([traced.id, unitTraced.id]));
  assert.deepEqual(plan.batches.find(batch => batch.includes(traced)), [traced]);
  assert.deepEqual(plan.batches.find(batch => batch.includes(unitTraced)), [unitTraced]);
  assert.deepEqual(plan.batches.find(batch => batch.includes(first)), [first, third]);
  assert.deepEqual(plan.batches.find(batch => batch.includes(unitA)), [unitA, unitB]);
});

test('critical path follows static lanes and adds the serial Electron stages', () => {
  const lint = check('lint', 'static');
  const typecheck = check('typecheck', 'static');
  const tooling = check('tooling', 'static');
  const runtime = check('runtime', 'runtime');
  const other = check('other', 'runtime');
  const lifecycle = check('lifecycle', 'lifecycle');
  const history = {
    lint: result(lint, 200), typecheck: result(typecheck, 800), tooling: result(tooling, 500),
    runtime: result(runtime, 900), other: result(other, 300), lifecycle: result(lifecycle, 1100),
  };
  const plan = optimize([lint, runtime, tooling, lifecycle, typecheck, other], history);
  const parallel = availableParallelism() > 1;
  assert.deepEqual(plan.batches.map(([check]) => check.id), ['typecheck', 'tooling', 'lint', 'runtime', 'other', 'lifecycle']);
  assert.deepEqual(plan.stages, [parallel ? [[0], [1, 2]] : [[0, 1, 2]], [[3, 4]], [[5]]]);
  assert.equal(plan.estimatedWorkMs, 3800);
  assert.equal(plan.estimatedCriticalPathMs, parallel ? 3100 : 3800);
});

test('batch measurements are counted once and a partial history is not an exact match', () => {
  const a = check('a', 'runtime', 'group');
  const b = check('b', 'runtime', 'group');
  const batch = {id: 'original', durationMs: 4000, size: 2};
  const history = {a: result(a, 3900, batch), b: result(b, 0, batch)};
  assert.deepEqual(optimize([a, b], history).batchEstimates, [{durationMs: 4000, source: 'measured', unknownChecks: 0}]);
  history.a = result(a, 2000, {id: 'rerun', durationMs: 2000, size: 1});
  const subset = optimize([b], history);
  assert.equal(subset.batchEstimates[0].source, 'modeled');
  assert.ok(subset.estimatedWorkMs > 0 && subset.estimatedWorkMs < batch.durationMs);
});

test('consolidated test estimates account for the test runner’s concurrent file execution', () => {
  const fast = check('fast', 'unit');
  const medium = check('medium', 'unit');
  const slow = check('slow', 'unit');
  const history = {fast: result(fast, 1000), medium: result(medium, 2000), slow: result(slow, 4000)};
  const plan = optimize([fast, medium, slow], history);
  assert.deepEqual(plan.batches, [[slow, medium, fast]]);
  assert.ok(plan.estimatedWorkMs >= 4000);
  if (availableParallelism() > 2) assert.ok(plan.estimatedWorkMs < 7000);
  else assert.ok(plan.estimatedWorkMs >= 7000);
});

test('unknown and incompatible timings get a nonzero estimate, while unsupported checks stay in the plan', () => {
  const historical = check('stale', 'static');
  const moved = check('moved', 'static');
  const unknown = check('unknown', 'runtime');
  const unsupported = {...check('unsupported', 'native'), platforms: ['other-platform']};
  const history = {
    stale: {...result(historical, 2800), stale: true},
    moved: {...result(moved, 0, {id: 'old', durationMs: 0, size: 1}), file: 'old.mjs'},
    unknown: result(unknown, Infinity),
  };
  const plan = optimize([unsupported, moved, historical, unknown], history);
  assert.equal(plan.unknownChecks, 2);
  for (const [i, [entry]] of plan.batches.entries()) {
    const estimate = plan.batchEstimates[i];
    if (entry === historical) assert.deepEqual(estimate, {durationMs: 2800, source: 'measured', unknownChecks: 0});
    else if (entry === unsupported) assert.equal(estimate.durationMs, 0);
    else {
      assert.equal(estimate.unknownChecks, 1);
      assert.ok(estimate.durationMs > 0);
    }
  }
  assert.deepEqual(plan.launches, {unbatched: 3, planned: 3, saved: 0});
});
