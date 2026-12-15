import assert from 'node:assert/strict';
import {execFileSync, spawnSync} from 'node:child_process';
import {mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import {test} from 'node:test';
import type {TestContext} from 'node:test';
import type {Catalog, Check} from './catalog.ts';
import {applyObservations, auditObservations, createObserver, tracingAvailable} from './observe.ts';

function fixture(t: TestContext) {
  const temporary = mkdtempSync(join(tmpdir(), 'omgui-observation-test-'));
  const root = join(temporary, 'repo with spaces');
  const previous = process.env.TMPDIR;
  process.env.TMPDIR = join(temporary, 'state');
  mkdirSync(process.env.TMPDIR);
  mkdirSync(root);
  t.after(() => {
    if (previous === undefined) delete process.env.TMPDIR;
    else process.env.TMPDIR = previous;
    rmSync(temporary, {recursive: true, force: true});
  });
  const git = (...args: string[]) => execFileSync('git', args, {cwd: root, stdio: 'pipe'});
  git('init', '--quiet');
  const check: Check = {id: 'example.reader', feature: 'example', tier: 'native', file: 'desktop/features/example/native/reader.test.mjs'};
  const sibling: Check = {...check, id: 'example.sibling', file: check.file.replace('reader', 'sibling')};
  const catalog: Catalog = {features: ['example'], checks: [sibling, check], dependencies: {}, graph: {reverse: new Map(), dependencies: {}}};
  function write(file: string, text = 'sample') {
    const absolute = join(root, file);
    mkdirSync(dirname(absolute), {recursive: true});
    writeFileSync(absolute, text);
    return absolute;
  }
  const observe = createObserver(root);
  function run(checks: Check[]) {
    const observer = observe(checks);
    const env = {...process.env};
    delete env.NODE_TEST_CONTEXT;
    const {command, args} = observer.wrap(process.execPath, ['--test', check.file]);
    const result = spawnSync(command, args, {cwd: root, encoding: 'utf8', env});
    const traced = observer.finish(result.status === 0 ? checks.map(({id}) => id) : []);
    return {...result, traced};
  }
  return {root, git, check, sibling, catalog, write, run};
}

test('audits successful descendant reads of tracked files without assigning them to another check', t => {
  if (!tracingAvailable()) return t.skip('Linux strace with ptrace permissions required');
  const {root, git, check, sibling, catalog, write, run} = fixture(t);
  const input = 'fixtures/data > café.txt';
  write(input);
  write('fixtures/declared/payload');
  write('fixtures/output');
  write('desktop/dist/generated.txt');
  write('desktop/node_modules/package/input.txt');
  write('tooling/verification/result-tests.ts');
  symlinkSync(write('../outside.txt'), join(root, 'fixtures/escape'));
  write(sibling.file, 'export {};');
  write(check.file, `
    import {execFileSync} from 'node:child_process';
    import {test} from 'node:test';
    test('reads from another process', () => {
      const program = ${JSON.stringify(`
        const fs = require('node:fs');
        process.chdir('fixtures');
        for (const file of [${JSON.stringify(input.slice('fixtures/'.length))}, 'declared/payload', 'untracked', 'escape', '../desktop/dist/generated.txt', '../desktop/node_modules/package/input.txt', '../tooling/verification/result-tests.ts']) fs.readFileSync(file);
        fs.writeFileSync('output', 'changed');
      `)};
      execFileSync(process.execPath, ['-e', program]);
    });
  `);
  git('add', '--force', '.');
  write('fixtures/untracked');
  catalog.graph.reverse.set('fixtures/declared/', new Set([check.file]));

  const result = run([check]);
  assert.equal(result.status, 0, result.stderr + result.stdout);
  assert.equal(result.traced, true);
  const report = auditObservations(root, catalog);
  assert.deepEqual(report.observed, [check.id]);
  assert.deepEqual(report.unobserved, [sibling.id]);
  assert.deepEqual(report.violations, [`${check.id}: undeclared tracked input ${JSON.stringify(input)}`]);
  assert.deepEqual(applyObservations(root, catalog, [input]), [check]);
  assert.deepEqual(applyObservations(root, catalog, ['fixtures/output', 'fixtures/untracked', 'fixtures/escape']), []);
  assert.equal(catalog.graph.reverse.has(input), false);
});

test('keeps previous inputs for affected selection without treating an ambiguous or failed run as evidence', t => {
  if (!tracingAvailable()) return t.skip('Linux strace with ptrace permissions required');
  const {root, git, check, sibling, catalog, write, run} = fixture(t);
  const source = `
    import {readFileSync} from 'node:fs';
    import {test} from 'node:test';
    test('reads the configured input', () => {
      readFileSync('data');
    });
  `;
  write(check.file, source);
  write(sibling.file, 'export {};');
  write('data');
  write('alternate');
  git('add', '.');

  const ambiguous = run([check, sibling]);
  assert.equal(ambiguous.status, 0);
  assert.equal(ambiguous.traced, false);
  const missing = createObserver(root)([check]);
  missing.wrap(process.execPath, ['--test', check.file]);
  assert.equal(missing.finish([check.id]), false);
  assert.deepEqual(auditObservations(root, catalog).observed, []);
  rmSync(join(root, 'data'));
  const failed = run([check]);
  assert.equal(failed.status, 1);
  assert.equal(failed.traced, false);
  assert.deepEqual(applyObservations(root, catalog, ['data']), []);
  write('data');
  assert.equal(run([check]).status, 0);

  write(check.file, source.replace("'data'", "'alternate'"));
  const stale = auditObservations(root, catalog);
  assert.deepEqual(stale.observed, []);
  assert.deepEqual(stale.violations, []);
  assert.equal(run([check]).status, 0);
  rmSync(join(root, 'data'));
  git('add', '-u');
  const report = auditObservations(root, catalog);
  assert.deepEqual(report.violations, [`${check.id}: undeclared tracked input "alternate"`]);
  assert.deepEqual(applyObservations(root, catalog, ['data']), [check]);
});
