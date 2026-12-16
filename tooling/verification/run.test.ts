import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname, isAbsolute, join} from 'node:path';
import type {TestContext} from 'node:test';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {scenarioResults} from '../driver/scenario-results.mjs';
import type {Check, Tier} from './catalog.ts';
import {coverage, results, run} from './run.ts';

function fixture(t: TestContext) {
  const temporary = mkdtempSync(join(tmpdir(), 'omgui-runner-'));
  const root = join(temporary, 'repo with spaces');
  const state = join(temporary, 'state');
  const keys = ['TMPDIR', 'TMP', 'TEMP', 'OMGUI_RESULT_DIR', 'CI_INPUT_KEY', 'GITHUB_SHA', 'GITHUB_RUN_ATTEMPT'];
  const original = keys.map(key => process.env[key]);
  mkdirSync(state);
  for (const key of ['TMPDIR', 'TMP', 'TEMP']) process.env[key] = state;
  t.after(() => {
    keys.forEach((key, index) => {
      const value = original[index];
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    });
    rmSync(temporary, {recursive: true, force: true});
  });
  function write(file: string, content: string) {
    const path = join(root, file);
    mkdirSync(dirname(path), {recursive: true});
    writeFileSync(path, content);
  }
  function check(name: string, tier: Tier, source?: string, group?: string): Check {
    const base = 'desktop/features/example';
    const file = tier === 'unit' ? `${base}/${name}.test.tsx`
      : tier === 'native' ? `${base}/native/${name}.test.mjs`
        : `${base}/verify/${name}.${tier}.mjs`;
    if (source !== undefined) write(file, source);
    return {id: `example.${name}`, feature: 'example', tier, file, group};
  }
  return {root, write, check};
}

const nodeTests = "import assert from 'node:assert/strict'; import {test, describe} from 'node:test';";

test('grouped files reject skipped and todo cases even alongside passing tests', async t => {
  const {root, check} = fixture(t);
  const unit = check('typescript', 'unit', `${nodeTests}
    enum Example { Answer = 42 }
    test('transforms TypeScript', () => assert.equal(Example.Answer, 42));
  `);
  const modules = join(root, 'desktop', 'node_modules');
  mkdirSync(modules);
  symlinkSync(fileURLToPath(new URL('../../desktop/node_modules/tsx', import.meta.url)), join(modules, 'tsx'), 'junction');
  const pass = check('passing', 'native', `${nodeTests}
    import {basename} from 'node:path';
    test('runs in desktop without the unit loader', () => {
      assert.equal(basename(process.cwd()), 'desktop');
      assert.ok(!process.execArgv.includes('tsx'));
    });
  `);
  const partial = check('partial', 'native', `${nodeTests}
    test('runs', () => {});
    test('optional fixture', t => t.skip('missing dependency'));
  `);
  const todo = check('todo', 'native', `${nodeTests}
    test('runs', () => {});
    test('not ready', {todo: true}, () => assert.fail('not implemented'));
  `);
  const failed = check('failing', 'native', `${nodeTests}
    console.error('native diagnostic');
    test('asserts behavior', () => assert.equal('actual', 'expected'));
  `);
  const skip = check('skipping', 'native', `${nodeTests}
    test('runs', () => {});
    describe.skip('requires an optional native feature', () => test('unused', () => assert.fail('skipped')));
  `);
  const allSkipped = check('allSkipped', 'native', `${nodeTests} test.skip('optional', () => {});`);
  const empty = check('empty', 'native', `${nodeTests} describe('empty suite', () => {});`);
  const notATest = check('plainModule', 'native', 'export {};');
  const missing = check('missing', 'native');
  const outcomes = await run(root, [pass, failed, partial, todo, skip, allSkipped, empty, notATest, unit, missing]);
  assert.equal(outcomes[0].id, unit.id);
  const history = results(root);
  assert.equal(history[unit.id].status, 'passed', JSON.stringify(history[unit.id]));
  assert.equal(history[pass.id].status, 'passed', JSON.stringify(history[pass.id]));
  assert.equal(history[pass.id].tests?.passed, 1);
  assert.equal(history[partial.id].tests?.skipped, 1);
  assert.equal(history[todo.id].tests?.todo, 1);
  for (const check of [partial, todo, skip]) {
    assert.equal(history[check.id].tests?.passed, 1);
    assert.equal(history[check.id].status, 'failed');
    assert.match(history[check.id].message ?? '', /skipped or marked todo/);
  }
  assert.equal(history[failed.id].status, 'failed');
  assert.equal(history[failed.id].executed, true);
  assert.match(history[failed.id].output ?? '', /native diagnostic/);
  assert.match(history[failed.id].output ?? '', /expected/);
  assert.equal(history[allSkipped.id].status, 'failed');
  assert.equal(history[allSkipped.id].executed, false);
  assert.match(history[allSkipped.id].message ?? '', /skipped or marked todo/);
  for (const noCases of [empty, notATest]) {
    assert.equal(history[noCases.id].status, 'failed');
    assert.equal(history[noCases.id].executed, false);
    assert.match(history[noCases.id].message ?? '', /No test cases ran/);
  }
  assert.equal(history[missing.id].status, 'failed');
  assert.match(history[missing.id].message ?? '', /Missing check file/);
});

test('metrics survive quiet passes and failures, with strict and inclusive platform limits', async t => {
  const {root, check} = fixture(t);
  const source = `${nodeTests} import {metric} from '${new URL('../driver/metric.mjs', import.meta.url).href}';`;
  const checks = [
    check('pass', 'native', `${source} test('inclusive', () => metric('peak', 100, {unit: 'rows', budget: {lte: 100}}));`),
    check('fail', 'native', `${source} console.error('strict diagnostic');
      test('strict', () => metric('live', 211, {unit: 'ms', budget: {lt: {default: 500, [process.platform]: 211}}}));`),
    check('assert', 'native', `${source} test('failure', () => { metric('first', 17, {unit: 'ms'}); assert.fail('later'); });`),
  ];
  await run(root, checks);
  const history = results(root);
  assert.equal(history['example.pass'].status, 'passed');
  assert.deepEqual(history['example.pass'].metrics, [{name: 'peak', value: 100, unit: 'rows', budget: {lte: 100}}]);
  assert.equal(history['example.fail'].status, 'failed');
  assert.match(history['example.fail'].message ?? '', /live: 211 ms; budget < 211 ms/);
  assert.match(history['example.fail'].output ?? '', /strict diagnostic/);
  assert.equal(history['example.assert'].status, 'failed');
  assert.deepEqual(history['example.assert'].metrics, [{name: 'first', value: 17, unit: 'ms'}]);
});

test('direct quiet native runner exits unsuccessfully with captured budget diagnostics', t => {
  const {root, check} = fixture(t);
  const sample = check('budget', 'native', `${nodeTests}
    import {metric} from '${new URL('../driver/metric.mjs', import.meta.url).href}';
    test('latency', () => {
      console.log('sample output');
      console.error('sample error');
      metric('duration', 2, {unit: 'ms', budget: {lte: 1}});
    });`);
  const runner = fileURLToPath(new URL('./result-tests.ts', import.meta.url));
  const env = {...process.env};
  delete env.NODE_TEST_CONTEXT;
  const child = spawnSync(process.execPath, ['--experimental-strip-types', runner, 'native', 'quiet', sample.file],
    {cwd: join(root, 'desktop'), encoding: 'utf8', env});
  assert.equal(child.status, 1, child.stderr);
  const result = JSON.parse(child.stdout);
  assert.equal(result.status, 'failed');
  assert.match(result.message, /duration: 2 ms; budget <= 1 ms/);
  assert.match(result.output, /sample output/);
  assert.match(result.output, /sample error/);
});

test('an empty CI attempt cannot publish results', async t => {
  const {root, check} = fixture(t);
  Object.assign(process.env, {OMGUI_RESULT_DIR: root, CI_INPUT_KEY: 'key', GITHUB_SHA: 'sha', GITHUB_RUN_ATTEMPT: ''});
  await assert.rejects(run(root, [check('example', 'native', '')]), /Missing CI result metadata/);
});

test('malformed metric files fail only their check and preserve complete samples', async t => {
  const {root, check} = fixture(t);
  const broken = (name: string, text: string) => check(name, 'native', `${nodeTests}
    import {createHash} from 'node:crypto';
    import {writeFileSync} from 'node:fs';
    import {join} from 'node:path';
    test('truncated', () => writeFileSync(join(process.env.OMGUI_METRIC_DIR,
      'metrics-' + createHash('sha256').update(process.argv[1]).digest('hex') + '.jsonl'), ${JSON.stringify(text)}));`);
  const metric = {name: 'peak', unit: 'rows', value: 17};
  await run(root, [broken('empty', ''), broken('partial', `${JSON.stringify(metric)}\n{"name":`),
    check('good', 'native', `${nodeTests} test('good', () => {});`)]);
  const saved = results(root);
  assert.equal(saved['example.empty'].status, 'failed');
  assert.equal(saved['example.partial'].status, 'failed');
  assert.deepEqual(saved['example.partial'].metrics, [metric]);
  assert.equal(saved['example.good'].status, 'passed');
});

test('invalid tooling output fails the command without losing earlier measurements', async t => {
  const {root, write} = fixture(t);
  const metric = {name: 'peak', unit: 'rows', value: 17};
  const packageFile = 'desktop/package.json';
  write(packageFile, JSON.stringify({scripts: {'test:tooling': 'node output.mjs'}}));
  write('desktop/output.mjs', `
    console.log(JSON.stringify({check: 'ok', status: 'passed', metrics: [${JSON.stringify(metric)}]}));
    console.log('{"check":');
    console.log(JSON.stringify({check: 'broken', status: 'passed', metrics: {}}));`);
  const [result] = await run(root, [{id: 'repo.tooling', tier: 'static', feature: 'repo', file: packageFile}]);
  assert.equal(result.status, 'failed');
  assert.match(result.message ?? '', /Invalid tooling result/);
  assert.deepEqual(result.metrics, [metric]);
});

test('completed metrics reach the CI artifact before the next file finishes', async t => {
  const {root, check} = fixture(t);
  Object.assign(process.env, {OMGUI_RESULT_DIR: root, CI_INPUT_KEY: 'key', GITHUB_SHA: 'sha', GITHUB_RUN_ATTEMPT: '2'});
  const first = check('first', 'native', `${nodeTests}
    import {metric} from '${new URL('../driver/metric.mjs', import.meta.url).href}';
    test('first', () => metric('peak', 11, {unit: 'rows', budget: {lte: 10}}));`);
  const second = check('second', 'native', `${nodeTests}
    import {existsSync, readFileSync, watch} from 'node:fs';
    import {once} from 'node:events';
    test('read prior result while still running', async () => {
      const path = '../results-example.first.jsonl';
      const events = watch('..', (_, name) => { if (name === 'results-example.first.jsonl') events.emit('ready'); });
      try {
        if (!existsSync(path)) await once(events, 'ready', {signal: AbortSignal.timeout(5000)});
        const result = JSON.parse(readFileSync(path));
        assert.equal(result.status, 'failed');
        assert.equal(result.metrics[0].value, 11);
        assert.equal(result.attempt, 2);
        assert.equal(result.inputKey, 'key');
      } finally {
        events.close();
      }
    });`);
  const outcomes = await run(root, [first, second]);
  assert.deepEqual(outcomes.map(row => row.status), ['failed', 'passed'], JSON.stringify(outcomes));
  assert.equal(outcomes[0].batch?.size, 2);
});

test('local repo.tooling retains a failing budget from the tooling test runner', async t => {
  const {root, write} = fixture(t);
  const packageFile = 'desktop/package.json';
  const {scripts} = JSON.parse(readFileSync(new URL('../../desktop/package.json', import.meta.url), 'utf8'));
  write(packageFile, JSON.stringify({scripts: {'test:tooling': scripts['test:tooling']}}));
  symlinkSync(fileURLToPath(new URL('../../desktop/node_modules', import.meta.url)), join(root, 'desktop/node_modules'), 'junction');
  write('tooling/tsconfig.json', JSON.stringify({
    compilerOptions: {noEmit: true, skipLibCheck: true, typeRoots: ['../desktop/node_modules/@types'], types: ['node']},
    files: ['sample.test.ts'],
  }));
  for (const file of ['tooling/driver/metric.mjs', 'tooling/verification/result-tests.ts']) {
    write(file, readFileSync(new URL(`../../${file}`, import.meta.url), 'utf8'));
  }
  write('tooling/sample.test.ts', `
    import {metric} from './driver/metric.mjs';
    metric('latency', 2, {unit: 'ms', budget: {lt: 1}});
    import {test} from 'node:test';
    test('passes', () => {});
  `);
  const [result] = await run(root, [{id: 'repo.tooling', tier: 'static', feature: 'repo', file: packageFile}]);
  assert.equal(result.status, 'failed');
  assert.match(result.message ?? '', /latency: 2 ms; budget < 1 ms/, JSON.stringify(result));
  assert.equal(result.metrics[0].value, 2);
});

test('unverified group members never pass and a failed invariant is not attributed to the last check', () => {
  for (const active of ['', undefined, '9', ' 0']) {
    const paths = ['a', 'b', 'c'];
    assert.deepEqual(scenarioResults(paths, active, 'harness contact'),
      paths.map(check => ({check, status: 'failed', message: 'Group failed: harness contact'})));
  }
  assert.deepEqual(scenarioResults(['a', 'b', 'c'], '1', 'assertion'), [
    {check: 'a', status: 'skipped', message: 'Group invariants not verified'},
    {check: 'b', status: 'failed', message: 'assertion'},
    {check: 'c', status: 'skipped', message: 'Earlier check failed in this group'},
  ]);
});

test('runtime isolation, nonzero exits and missing reports are reflected per check', async t => {
  const {root, write, check} = fixture(t);
  write('tooling/driver/run.mjs', `
    import {appendFileSync, writeFileSync} from 'node:fs';
    import {basename, isAbsolute} from 'node:path';
    const files = process.argv.slice(2);
    appendFileSync('invocations.jsonl', JSON.stringify(files) + '\\n');
    if (!isAbsolute(process.env.OMGUI_SCREENSHOT)) throw Error('Expected an absolute artifact path');
    writeFileSync(process.env.OMGUI_SCREENSHOT, 'screenshot');
    for (const file of files) {
      const behavior = basename(file).split('.')[0];
      if (behavior === 'silent') continue;
      if (behavior === 'blocked') {
        console.log(JSON.stringify({check: file, status: 'skipped', message: 'Earlier check failed'}));
      } else if (behavior === 'rejects') {
        console.error('driver diagnostic');
        console.log(JSON.stringify({check: file, status: 'failed', message: 'assertion failed'}));
        process.exitCode = 1;
      } else {
        console.log(JSON.stringify({check: file, status: 'passed'}));
        if (behavior === 'teardown') process.exitCode = 2;
      }
    }
  `);
  const first = check('first', 'runtime', '', 'shared');
  const isolated = check('teardown', 'runtime', '');
  const failed = check('rejects', 'runtime', '', 'shared');
  const blocked = check('blocked', 'runtime', '', 'shared');
  const missing = check('silent', 'runtime', '');
  const lifecycle = check('last', 'lifecycle', '', 'shared');
  const unsupported = {...check('unsupported', 'runtime', ''), platforms: [process.platform === 'linux' ? 'win32' : 'linux']};
  const executed = await run(root, [lifecycle, first, isolated, failed, blocked, missing, unsupported], {artifacts: 'screenshots'});
  const invocations = readFileSync(join(root, 'invocations.jsonl'), 'utf8').trim().split('\n').map(line => JSON.parse(line));
  assert.deepEqual(invocations.slice(0, -1).sort(), [[first.file, failed.file, blocked.file], [isolated.file], [missing.file]].sort());
  assert.deepEqual(invocations.at(-1), [lifecycle.file]);
  const history = results(root);
  assert.equal(history[first.id].status, 'passed');
  assert.equal(history[first.id].batch?.size, 3);
  assert.deepEqual(history[first.id].batch, history[failed.id].batch);
  assert.notEqual(history[first.id].batch?.id, history[isolated.id].batch?.id);
  assert.equal(history[failed.id].status, 'failed');
  assert.match(history[failed.id].message ?? '', /assertion failed/);
  assert.match(history[failed.id].output ?? '', /driver diagnostic/);
  assert.equal(history[blocked.id].status, 'skipped');
  assert.equal(history[isolated.id].status, 'failed');
  assert.match(history[isolated.id].message ?? '', /Exited with code 2/);
  assert.equal(history[missing.id].status, 'failed');
  assert.equal(history[missing.id].executed, false);
  assert.match(history[missing.id].message ?? '', /No driver result/);
  assert.equal(history[unsupported.id].status, 'skipped');
  for (const result of executed.filter(result => result.status !== 'skipped')) {
    assert.ok(result.artifact && isAbsolute(result.artifact));
    assert.equal(readFileSync(result.artifact, 'utf8'), 'screenshot');
  }
  assert.notEqual(history[lifecycle.id].artifact, history[first.id].artifact);
});

test('concurrent results are retained, stale failures can be retried, and coverage counts current evidence', async t => {
  const {root, write, check} = fixture(t);
  write('tooling/driver/run.mjs', `
    import {readFileSync} from 'node:fs';
    for (const file of process.argv.slice(2)) {
      const status = readFileSync(file, 'utf8') === 'pass' ? 'passed' : 'failed';
      console.log(JSON.stringify({check: file, status}));
      if (status === 'failed') process.exitCode = 1;
    }
  `);
  const pass = check('observed', 'runtime', 'pass');
  const failed = check('retry', 'runtime', 'fail');
  const skipped = {...check('incompatible', 'runtime', 'pass'), platforms: ['unsupported']};
  const unrun = check('registered', 'runtime', 'pass');
  await Promise.all([run(root, [pass, skipped]), run(root, [failed])]);
  const before = results(root);
  assert.equal(before[failed.id].status, 'failed');
  assert.equal(before[failed.id].stale, false);
  write(failed.file, 'pass');
  const stale = results(root);
  assert.equal(stale[failed.id].status, 'failed');
  assert.equal(stale[failed.id].stale, true);
  const registered = [pass, failed, skipped, unrun];
  const report = coverage(registered, stale);
  assert.deepEqual(report.checks.map(check => check.status), ['passed', 'stale', 'skipped', 'unrun']);
  assert.equal(report.executed, 1);
  assert.equal(report.registered, 4);
  assert.equal(report.byTier.runtime.stale, 1);
  await run(root, [failed]);
  const latest = coverage(registered, results(root));
  assert.equal(latest.passed, 2);
  assert.equal(latest.failed, 0);
  assert.equal(latest.stale, 0);
});
