import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdirSync, readFileSync, symlinkSync, writeFileSync} from 'node:fs';
import {join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {certificate, certify, schedule} from '../verification/certificate.ts';
import {inventory} from '../verification/inventory.ts';
import {analyze} from '../verification/plan.ts';
import {repository} from '../verification/repository.ts';
import {policy} from './discover.ts';
import {mutate} from './index.ts';

const input = 'desktop/app/compare.ts';
const unit = 'desktop/app/compare.test.ts';
const source = `export function greater(a: number, b: number) {
  return a > b;
}
export const unchanged = true;
`;
const weak = `import {test} from 'node:test';
import assert from 'node:assert/strict';
import {greater} from './compare.ts';
test('different numbers', () => assert.equal(greater(3, 2), true));`;
const strong = `${weak}\ntest('boundary', () => assert.equal(greater(2, 2), false));`;
const modules = fileURLToPath(new URL('../../desktop/node_modules', import.meta.url));

test('a surviving changed operator requires a matching reason; a killed one cannot use it', async t => {
  const {root, base, commit} = repository(t, {
    [input]: source.replace('a > b', 'a < b'), [unit]: weak, [policy]: '[]',
    'desktop/app/unrelated.test.ts': `import {test} from 'node:test'; test('unrelated', () => {throw new Error()});`,
  });
  commit({[input]: source});
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  const first = await mutate(root, base);
  assert.equal(first.ok, false);
  assert.deepEqual(first.files.map(({checks}) => checks), [[unit]]);
  assert.deepEqual(first.results.map(({line, status}) => [line, status]), [[2, 'survived']]);
  const [{key}] = first.results;
  const path = join(root, policy);
  writeFileSync(path, JSON.stringify([{key, reason: 'Equal inputs are forbidden by the caller'}]));
  writeFileSync(join(root, input), '\n' + source);
  assert.equal((await mutate(root, base)).ok, true);
  writeFileSync(join(root, unit), strong);
  const stale = await mutate(root, base);
  assert.equal(stale.ok, false);
  assert.match(stale.violations[0], /unused equivalent/);
  writeFileSync(path, '[]');
  const killed = await mutate(root, base);
  assert.equal(killed.ok, true);
  assert.deepEqual(killed.results.map(result => result.status), ['killed']);
  assert.equal(readFileSync(join(root, input), 'utf8'), '\n' + source);
  writeFileSync(path, JSON.stringify([{key, reason: ' '}]));
  await assert.rejects(mutate(root, base), /invalid or duplicate/);
});

test('untracked JS with Unicode and identical arrow bodies produces distinct fingerprints', async t => {
  const {root, base} = repository(t, {[policy]: '[]'});
  mkdirSync(join(root, 'desktop/app'), {recursive: true});
  writeFileSync(join(root, 'desktop/app/limits.js'), `export const café = n => n > Infinity;\nexport const thé = n => n > Infinity;`);
  const report = await mutate(root, base);
  assert.equal(report.survivors, 0);
  assert.equal(report.ok, false);
  assert.equal(report.evidence, 'none');
  assert.deepEqual(report.results.map(result => result.status), ['unexercised', 'unexercised']);
  assert.notEqual(report.results[0].key, report.results[1].key);
  assert.deepEqual(report.results.map(result => result.line).sort(), [1, 2]);
});

test('a broken baseline is not a kill', async t => {
  const {root, base, commit} = repository(t, {[unit]: strong});
  commit({[input]: source.replace('a > b', 'a < b')});
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  await assert.rejects(mutate(root, base), /Unmodified tests failed/);
});

test('expensive checks reduce the sample and unverified reasons fail', async t => {
  const {root, base, commit} = repository(t, {[unit]: weak, [policy]: '[]'});
  commit({[input]: source + 'export const flags = [true, false, true, false];'});
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  const history = join(root, 'timings.json');
  const original = process.env.OMGUI_TIMINGS;
  t.after(() => {
    if (original === undefined) delete process.env.OMGUI_TIMINGS;
    else process.env.OMGUI_TIMINGS = original;
  });
  process.env.OMGUI_TIMINGS = history;
  writeFileSync(history, JSON.stringify({'app.compare': {tier: 'unit', platform: process.platform, file: unit, durationMs: 35000, executed: true}}));
  const a = await mutate(root, base);
  writeFileSync(history, '{}');
  const b = await mutate(root, base);
  assert.equal(a.sampled, 1);
  assert.equal(a.total, 6);
  assert.equal(a.results[0].key, b.results[0].key);
  const late = b.results[1].key;
  writeFileSync(join(root, policy), JSON.stringify([{key: late, reason: 'Outside caller contract'}]));
  const limited = await mutate(root, base, {...a.budget, fileCount: 1});
  assert.deepEqual(limited.pendingEquivalents, [late]);
  assert.ok(limited.violations.includes(`${policy}: unverified equivalent ${late}`));
  writeFileSync(join(root, unit), weak.replace('test(', 'test.skip('));
  const untested = await mutate(root, base);
  assert.equal(untested.ok, false);
  assert.ok(untested.pendingEquivalents.includes(late));
  assert.equal(untested.viable, 0);
});

test('class identities differ and a prior matching reason remains valid', async t => {
  const {root, base, commit} = repository(t, {[unit]: weak, [policy]: '[]', '.gitignore': 'desktop/node_modules'});
  const classes = ['A', 'B'].map(name => `export class ${name} { enabled(){ return true; } }`).join('\n');
  const src = `${source}${classes}\n`;
  commit({[input]: src});
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  const a = await mutate(root, base);
  const edits = a.results.filter(row => row.line > 4);
  assert.equal(new Set(edits.map(row => row.key)).size, 2);
  const next = commit({[policy]: JSON.stringify(edits.map(({key}) => ({key, reason: 'Example class'})))});
  writeFileSync(join(root, input), src.replace('class A { enabled(){ return true; } }', 'class A { enabled(){ return true; } }  '));
  const b = await mutate(root, next);
  assert.equal(b.justified.length, 2);
  assert.ok(b.ok);
  writeFileSync(join(root, input), source);
  const deleted = await mutate(root, next);
  for (const {key} of edits) assert.ok(deleted.violations.includes(`${policy}: unused equivalent ${key}`));
});

test('a waiver outside the scheduled languages must still match its source', async t => {
  const {root, base, commit} = repository(t, {[policy]: '[]'});
  commit({[input]: source});
  const first = await mutate(root, base);
  const {key} = first.results.find(row => row.line === 2)!;
  const merged = commit({[policy]: JSON.stringify([{key, reason: 'Different operands'}])});
  commit({'netd/empty.go': 'package empty\n'});
  const other = await mutate(root, merged);
  assert.ok(other.ok);
  assert.equal(other.total, 0);
  commit({[input]: null});
  const stale = await mutate(root, merged);
  assert.ok(stale.violations.includes(`${policy}: unused equivalent ${key}`));
});

test('renames and generated inputs never mutate unchanged lines', async t => {
  const old = 'desktop/app/old.ts';
  const {root, base, commit} = repository(t, {[old]: source, '.gitattributes': '*.generated.ts linguist-generated'});
  const renamed = commit({[old]: null, [input]: source, 'desktop/app/calculated.generated.ts': 'export const enabled = true;',
    'netd/example.go': '// Code generated by tool. DO NOT EDIT.\npackage example\nvar enabled = true'});
  const empty = await mutate(root, base);
  assert.equal(empty.total, 0);
  assert.equal(empty.status, 'no mutable changed lines');
  assert.ok(empty.ok);
  commit({[input]: null, [old]: source.replace('a > b', 'a < b')});
  const report = await mutate(root, renamed);
  assert.deepEqual(report.results.map(result => [result.file, result.line]), [[old, 2]]);
});

test('all skipped checks are not survivors and a stuck baseline is bounded', async t => {
  const {root, base, commit} = repository(t, {[unit]: weak.replace('test(', 'test.skip(')});
  commit({[input]: source});
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  const skipped = await mutate(root, base);
  assert.equal(skipped.evidence, 'none');
  assert.equal(skipped.ok, false);
  assert.equal(skipped.results[0].status, 'skipped');
  writeFileSync(join(root, unit), weak.replace('assert.equal(greater(3, 2), true)', 'Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0)'));
  const bounded = await mutate(root, base, {...skipped.budget, prMs: 5000, fileMs: 900});
  assert.equal(bounded.timeout, true);
  assert.equal(bounded.ok, false);
  assert.equal(bounded.evidence, 'none');
  assert.equal(bounded.results[0].status, 'timeout');
  assert.ok(bounded.durationMs < 5000);
});

test('an import-time throw kills a mutant even without registered tests', async t => {
  const {root, base, commit} = repository(t, {[unit]: strong});
  commit({[input]: source.replace('export const unchanged = true;', 'if (false) throw new Error("mutated");')});
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  const report = await mutate(root, base);
  assert.ok(report.ok);
  assert.deepEqual(report.results.map(row => row.status), ['killed', 'killed']);
});

test('untested files and a timeout do not displace a later kill under a one-mutant cap', async t => {
  const {root, base, commit} = repository(t, {[policy]: '[]'});
  commit(Object.fromEntries(['first', 'second', 'third'].map(name => [`desktop/app/${name}.ts`, 'export const flag = true;'])));
  const order = await mutate(root, base);
  const [, stuck, last] = order.results;
  for (const row of [stuck, last]) {
    const relative = row.file.slice('desktop/app/'.length);
    const body = row === stuck ? 'Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0)' : 'assert.ok(flag)';
    writeFileSync(join(root, row.file.replace('.ts', '.test.ts')), `import {test} from 'node:test';
import assert from 'node:assert/strict';
import {flag} from './${relative}';
test('flag', () => ${body});`);
  }
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  const report = await mutate(root, base, {...order.budget, prCount: 1, fileMs: 2000, prMs: 12000});
  assert.equal(report.ok, false);
  assert.deepEqual(report.results.map(row => row.status), ['unexercised', 'timeout', 'killed']);
  assert.equal(report.viable, 1);
});

test('Go build failures and inapplicable sources are not survivors', {skip: spawnSync('go', ['version']).error ? 'Go required' : false}, async t => {
  const {root, base, commit} = repository(t, {
    'netd/go.mod': 'module example.test/netd\n\ngo 1.23\n',
    'netd/example_test.go': 'package example\nimport "testing"\nfunc TestText(t *testing.T) { if Text() != "ab" { t.Fatal() } }',
  });
  commit({'netd/example.go': 'package example\nfunc Text() string {return "a" + "b"}',
    'netd/other_plan9.go': 'package example\nvar Other = true'});
  const report = await mutate(root, base);
  assert.equal(report.evidence, 'none');
  assert.deepEqual(report.results.map(row => row.status).sort(), ['unexercised', 'unviable']);
  assert.equal(report.ok, false);
});

test('a changed helper is rebuilt before the planned consumer runs', {
  skip: spawnSync('cargo', ['mutants', '--version']).status === 0 ? false : 'cargo-mutants required',
}, async t => {
  const file = 'crates/omgui-sandbox-stub/src/main.rs';
  const code = `fn main() {
    let n = 2;
    if n == 2 {
        println!("ready");
    }
}`;
  const {root, base, commit} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
    'crates/omgui-sandbox-stub/Cargo.toml': '[package]\nname="omgui-sandbox-stub"\nversion="0.1.0"\nedition="2021"\n',
    'crates/consumer/Cargo.toml': '[package]\nname="consumer"\nversion="0.1.0"\nedition="2021"\n',
    [file]: code.replace('n == 2', 'n != 2'),
    'crates/consumer/src/lib.rs': `#[test] fn checks_stub() {
        let path = std::env::var("OMGUI_SANDBOX_STUB").expect("omgui-sandbox-stub");
        let out = std::process::Command::new(path).output().unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "ready");
    }`,
  });
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], {cwd: root});
  assert.equal(lock.status, 0, lock.stderr.toString());
  commit({[file]: code});
  const report = await mutate(root, base);
  assert.ok(report.results.some(row => row.key.includes('FnValue')));
  assert.ok(report.results.some(row => row.key.includes('BinaryOperator')));
  assert.ok(report.results.every(row => row.status === 'killed'));
});

test('cargo test classifies a lint failure and an abort without touching the workspace target', {
  skip: spawnSync('cargo', ['mutants', '--version']).status === 0 ? false : 'cargo-mutants required',
}, async t => {
  const file = 'crates/consumer/src/lib.rs';
  const {root, base, commit} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
    'crates/consumer/Cargo.toml': '[package]\nname="consumer"\nversion="0.1.0"\nedition="2021"\n',
    [file]: '',
  });
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], {cwd: root});
  assert.equal(lock.status, 0, lock.stderr.toString());
  commit({[file]: `#![deny(unused_variables)]
pub fn equal(n: u8) -> bool { n == 1 }
#[test] fn check() {
    if !equal(1) { std::process::abort(); }
}`});
  const original = process.env.CARGO_TARGET_DIR;
  t.after(() => {
    if (original === undefined) delete process.env.CARGO_TARGET_DIR;
    else process.env.CARGO_TARGET_DIR = original;
  });
  process.env.CARGO_TARGET_DIR = 'target';
  const report = await mutate(root, base);
  assert.ok(report.results.some(row => row.status === 'unviable'));
  assert.ok(report.results.some(row => row.status === 'killed'));
  assert.throws(() => readFileSync(join(root, 'target/debug/.cargo-lock')), {code: 'ENOENT'});
});

test('only product and equivalent changes require independent execution evidence', t => {
  const {root, base, commit} = repository(t, {[input]: source, [policy]: '[]'});
  const tests = commit({[unit]: weak});
  assert.equal(certify(root, base).obligations.some(o => o.job === 'mutation'), false);
  const change = commit({[input]: source.replace('a > b', 'a < b')});
  const cert = certify(root, tests);
  const obligation = cert.obligations.find(o => o.job === 'mutation')!;
  assert.equal(obligation.selected, true);
  assert.equal(obligation.ran, false);
  assert.ok(cert.marked.includes(obligation.node));
  assert.deepEqual(obligation.expected, ['mutation-report']);
  commit({[policy]: '[ ]'});
  assert.ok(certify(root, change).obligations.some(o => o.job === 'mutation'));
  const analysis = analyze(root, change, 'HEAD', {name: 'merge_group', ref: '', mutationBase: tests});
  assert.ok(analysis.plan.mutation.includes(input));
  const scheduled = schedule(analysis.plan);
  scheduled.outputs.mutation_key = '';
  assert.throws(() => certificate(inventory(root), analysis, scheduled), /Not wired: linux mutation/);
});
