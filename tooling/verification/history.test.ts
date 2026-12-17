import assert from 'node:assert/strict';
import {mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {history, summarize, summary} from './history.ts';

function sample(status: 'passed' | 'failed' | 'skipped', inputKey: string, platform = 'linux', value = 1) {
  return {id: 'timeline', inputKey, sha: `sha-${value}`, platform, status, durationMs: value * 2,
    metrics: [{name: 'live', unit: 'ms', value, budget: {lt: 18}}]};
}

test('history partitions by platform and input and includes failed measurements but not skips', () => {
  const runs = Array.from({length: 20}, (_, i) => ({id: i + 1, attempt: 1, main: true, results: [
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

test('mixed outcomes within one workflow run are not independent flake evidence', () => {
  const mixed = {id: 8, attempt: 1, main: true, results: [sample('passed', 'K'), sample('failed', 'K')]};
  assert.equal(summarize([mixed])[0].flaky, false);
  assert.doesNotMatch(summary([mixed], [], 'owner/repo'), /Flaky on main/);
  for (const status of ['passed', 'failed'] as const) {
    const other = {id: 9, attempt: 1, main: true, results: [sample(status, 'K')]};
    const [pair] = summarize([mixed, other])[0].evidence;
    assert.notEqual(pair.failed.run, pair.passed.run);
  }
});

test('PR summary separates main flakes from prior exact-key passes and links evidence', () => {
  const runs = [
    {id: 10, attempt: 2, main: true, results: [sample('passed', 'A'), sample('failed', 'B')]},
    {id: 11, attempt: 1, main: true, results: [sample('failed', 'A')]},
    {id: 12, attempt: 1, main: false, results: [sample('passed', 'B')]},
    {id: 13, attempt: 1, main: true, results: [sample('passed', 'D')]},
  ];
  const report = summary(runs, [sample('failed', 'B'), sample('failed', 'D', 'win32'), sample('failed', 'D')], 'owner/repo');
  assert.match(report, /Flaky on main.*`A`.*runs\/10\/attempts\/2.*runs\/11/);
  assert.match(report, /Possibly flaky.*`D`.*runs\/13/);
  assert.doesNotMatch(report, /`B`|win32|runs\/12/);
  assert.deepEqual(summarize(runs, undefined, true), summarize(runs.filter(run => run.main), undefined, true));
});

test('a PR retry is reported only within that run, not as a matching pass on main', () => {
  const previous = {id: 7, attempt: 1, main: false, results: [sample('passed', 'K')]};
  const current = {...previous, attempt: 2, results: [sample('failed', 'K')]};
  const report = summary([], current.results, 'owner/repo', [current, previous]);
  assert.match(report, /Mixed results on retry in this run.*runs\/7\/attempts\/1.*runs\/7\/attempts\/2/);
  assert.doesNotMatch(report, /Flaky on main|Possibly flaky/);
});

test('history selects release pushes on main or all CI events on another head branch and isolates damaged records', t => {
  const root = mkdtempSync(join(tmpdir(), 'omgui-history-'));
  const env = process.env;
  process.env = {...env, XDG_CACHE_HOME: root, GITHUB_REPOSITORY: 'owner/repo'};
  t.after(() => {
    process.env = env;
    rmSync(root, {recursive: true, force: true});
  });
  const runs = [
    {id: 7, run_attempt: 1, event: 'pull_request', head_branch: 'main'},
    {id: 8, run_attempt: 1, event: 'push', head_branch: 'main'},
    {id: 9, run_attempt: 2, event: 'push', head_branch: 'main'},
    {id: 10, run_attempt: 2, event: 'pull_request', head_branch: 'task/a+b'},
    {id: 11, run_attempt: 1, event: 'workflow_dispatch', head_branch: 'task/a+b'},
  ];
  const gh = join(root, 'gh.mjs');
  writeFileSync(gh, `
    import {copyFileSync, existsSync} from 'node:fs';
    import {join} from 'node:path';
    const [command, path, id, , , , artifact, , dir] = process.argv.slice(2);
    if (command === 'api') {
      const {pathname, searchParams} = new URL(path, 'https://api.github.com');
      const main = searchParams.get('branch') === 'main';
      if (searchParams.get('status') !== 'completed' ||
          !pathname.endsWith(main ? '/release.yml/runs' : '/ci.yml/runs') ||
          searchParams.get('event') !== (main ? 'push' : null) ||
          (!main && searchParams.get('branch') !== 'task/a+b')) throw new Error(path);
      console.log(JSON.stringify(${JSON.stringify({workflow_runs: runs})}));
    }
    else if (existsSync(id + '-' + artifact)) copyFileSync(id + '-' + artifact, join(dir, 'results.jsonl'));
    else { console.error('no artifact matches'); process.exitCode = 1; }
  `);
  const failed = {...sample('failed', 'key'), attempt: 1};
  const passed = {...sample('passed', 'key'), attempt: 2};
  writeFileSync(join(root, '7-verification-history-1'), JSON.stringify({...failed, status: 'passed'}));
  writeFileSync(join(root, '9-verification-history-1'), [
    JSON.stringify(failed), '{"id":', JSON.stringify({...failed, metrics: [null]}),
    JSON.stringify({...failed, metrics: [{...failed.metrics[0], budget: 3}]}),
    JSON.stringify({...failed, id: 'unretried', status: 'passed'}),
  ].join('\n'));
  writeFileSync(join(root, '9-verification-history-2'), JSON.stringify(passed));
  writeFileSync(join(root, '10-verification-history-1'), JSON.stringify(failed));
  writeFileSync(join(root, '10-verification-history-2'), JSON.stringify(passed));
  writeFileSync(join(root, '11-verification-history-1'), JSON.stringify({...failed, inputKey: 'other'}));
  const report = history(root, [], [process.execPath, gh]);
  assert.deepEqual(report.runs.map(r => [r.id, r.attempt, r.samples]), [[9, 2, 1], [9, 1, 2]]);
  const [retried, stable] = report.checks;
  assert.equal(retried.metrics[0].count, 2);
  assert.equal(retried.evidence[0].failed.attempt, 1);
  assert.equal(retried.evidence[0].passed.attempt, 2);
  assert.equal(stable.passed, 1);
  const branch = history(root, ['--branch', 'task/a+b'], [process.execPath, gh]);
  assert.deepEqual(branch.runs.map(r => [r.id, r.attempt, r.main]), [[10, 2, false], [10, 1, false], [11, 1, false]]);
  const [check] = branch.checks;
  assert.deepEqual([check.passed, check.failed, check.flaky], [1, 2, true]);
  assert.deepEqual([check.evidence[0].failed.attempt, check.evidence[0].passed.attempt], [1, 2]);
});
