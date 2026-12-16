import assert from 'node:assert/strict';
import {test} from 'node:test';
import {summarize, summary} from './history.ts';

function sample(status: 'passed' | 'failed' | 'skipped', inputKey: string, platform = 'linux', value = 1) {
  return {id: 'timeline', inputKey, sha: `sha-${value}`, platform, status, durationMs: value * 2,
    metrics: [{name: 'live', unit: 'ms', value, budget: {lt: 18}}]};
}

test('history partitions by platform and input and includes failed measurements but not skips', () => {
  const runs = Array.from({length: 20}, (_, i) => ({id: i + 1, main: true, results: [
    sample(i === 19 ? 'failed' : 'passed', 'same', 'linux', i + 1),
    sample(i === 19 ? 'failed' : 'passed', i === 19 ? 'new' : 'old', 'win32'),
    sample('failed', 'old', 'darwin'), sample('skipped', 'same', 'linux', 999),
  ]}));
  const [mac, linux, windows] = summarize(runs, 'timeline', true);
  assert.equal(mac.flaky, false);
  assert.equal(windows.flaky, false);
  assert.equal(linux.flaky, true);
  assert.deepEqual([linux.passed, linux.failed, linux.durationMs.p95], [19, 1, 38]);
  assert.deepEqual(linux.metrics, [{name: 'live', unit: 'ms', budget: {lt: 18}, count: 20, p50: 10, p95: 19,
    p99: 20, max: 20, margin: -2, suggestedBudget: 24}]);
  assert.deepEqual(summarize(runs, 'unrelated'), []);
  assert.equal(summarize(runs)[1].metrics[0].suggestedBudget, undefined);
});

test('PR summary separates main flakes from prior exact-key passes and links evidence', () => {
  const runs = [
    {id: 10, main: true, results: [sample('passed', 'A'), sample('failed', 'B')]},
    {id: 11, main: true, results: [sample('failed', 'A')]},
    {id: 12, main: false, results: [sample('passed', 'B')]},
  ];
  const report = summary(runs, [sample('failed', 'B'), sample('failed', 'B', 'win32'), sample('failed', 'C')], 'owner/repo');
  assert.match(report, /Flaky on main.*`A`.*runs\/10.*runs\/11/);
  assert.match(report, /Possibly flaky.*`B`.*runs\/12/);
  assert.doesNotMatch(report, /Flaky on main.*`B`|win32|`C`/);
});
