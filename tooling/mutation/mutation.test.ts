import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync} from 'node:fs';
import {join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {certificate, certify, schedule} from '../verification/certificate.ts';
import {inventory} from '../verification/inventory.ts';
import {analyze} from '../verification/plan.ts';
import {check, repository} from '../verification/repository.ts';
import {policy} from './discover.ts';
import {mutate} from './index.ts';
import {cargoWorkspace} from '../verification/discovery-cargo.ts';
import {fitsBaseline, rustSuite} from './run.ts';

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

test('expensive checks reduce the sample without invalidating unsampled reasons', async t => {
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
  writeFileSync(join(root, policy), JSON.stringify(b.results.slice(0, 2).map(({key}) => ({key, reason: 'Outside caller contract'}))));
  const limited = await mutate(root, base, {...a.budget, fileCount: 1});
  assert.deepEqual(limited.pendingEquivalents, [late]);
  assert.ok(limited.ok);
  rmSync(join(root, unit));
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
  assert.deepEqual(b.justified.map(row => row.key), edits.filter(row => row.line === 5).map(row => row.key));
  assert.ok(b.ok);
  writeFileSync(join(root, input), source);
  const deleted = await mutate(root, next);
  for (const {key} of edits) assert.ok(deleted.violations.includes(`${policy}: unused equivalent ${key}`));
});

test('an unrelated change can consume the entire budget without exercising a merged equivalent', async t => {
  const {root, base, commit} = repository(t, {[policy]: '[]', [unit]: strong});
  const other = 'desktop/app/unrelated.ts';
  commit({[other]: 'export const flag = true;'});
  const [{key}] = (await mutate(root, base)).results;
  const merged = commit({[policy]: JSON.stringify([{key, reason: 'Only used for diagnostics'}])});
  commit({[input]: source.split('export const')[0]});
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  const result = await mutate(root, merged, {prCount: 1, fileCount: 1, prMs: 12000, fileMs: 5000});
  assert.deepEqual(result.results.map(row => [row.file, row.status]), [[input, 'killed']]);
  assert.ok(result.ok);
});

test('a waiver outside the scheduled languages must still match its source', async t => {
  const {root, base, commit} = repository(t, {[policy]: '[]'});
  commit({[input]: source});
  const first = await mutate(root, base);
  const {key} = first.results.find(row => row.line === 2)!;
  const invalid = key.replace(/→.*$/, '→==');
  const merged = commit({[policy]: JSON.stringify([key, invalid].map(key => ({key, reason: 'Different operands'})))});
  commit({'netd/empty.go': 'package empty\n'});
  const other = await mutate(root, merged);
  assert.deepEqual(other.violations, [`${policy}: unused equivalent ${invalid}`]);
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

test('a skipped baseline fails and a mutant causing a skip is not a kill', async t => {
  const {root, base, commit} = repository(t, {[unit]: weak.replace('test(', 'test.skip('), [input]: source.replace('a > b', 'a < b')});
  commit({[input]: source});
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  await assert.rejects(mutate(root, base), /Unmodified tests failed:.*\n.*skipped or marked todo/);
  writeFileSync(join(root, unit), weak.replace('() => assert', '{skip: greater(2, 2)}, () => assert'));
  const skipped = await mutate(root, base);
  assert.equal(skipped.ok, false);
  assert.equal(skipped.viable, 0);
  assert.equal(skipped.results[0].status, 'skipped');
});

test('a fresh suite defers only when overlapping exercised work exhausts the PR tail', () => {
  const first = {file: 'first', checks: ['app', 'addon'], total: 1, sampled: 1, viable: 1, costMs: 6000, elapsedMs: 19000};
  const next = {...first, file: 'next', checks: ['models', 'addon'], sampled: 0, viable: 0, costMs: 0, elapsedMs: 0};
  const reports = new Map([[first.file, first], [next.file, next]]);
  const result = {key: 'a', line: 1, file: first.file, durationMs: first.elapsedMs, status: 'killed' as const};
  assert.ok(fitsBaseline(next, reports, [result], 19001));
  assert.ok(fitsBaseline({...next, checks: ['netd']}, reports, [result], 11000));
  assert.ok(fitsBaseline(next, reports, [{...result, status: 'timeout'}], 11000));
  assert.equal(fitsBaseline(next, reports, [result], 11000), false);
  assert.equal(next.costMs, 19000);
  assert.equal(next.sampled, 0);
});

test('a stuck baseline is bounded', async t => {
  const stuck = weak.replace('assert.equal(greater(3, 2), true)', 'Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0)');
  const {root, base, commit} = repository(t, {[unit]: stuck});
  commit({[input]: source});
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  const bounded = await mutate(root, base, {prCount: 1, fileCount: 1, prMs: 5000, fileMs: 900});
  assert.equal(bounded.timeout, true);
  assert.equal(bounded.ok, false);
  assert.equal(bounded.evidence, 'none');
  assert.equal(bounded.results[0].status, 'timeout');
  assert.match(bounded.violations[0], /Baseline timed out \(infrastructure failure\)/);
  assert.ok(bounded.durationMs < 5000);
});

test('a hanging mutant counts as killed only at its own limit and the next sample reuses the clean sandbox and target', async t => {
  const {root, base, commit} = repository(t, {[policy]: '[]'});
  commit({'desktop/app/a.ts': 'export const flag = true;', 'desktop/app/b.ts': 'export const flag = true;'});
  const [first, second] = (await mutate(root, base)).results;
  const firstModule = first.file.slice('desktop/app/'.length);
  const secondModule = second.file.slice('desktop/app/'.length);
  writeFileSync(join(root, 'desktop/app/flags.test.ts'), `import {test} from 'node:test';
import assert from 'node:assert/strict';
import {existsSync, mkdirSync, writeFileSync} from 'node:fs';
import {join} from 'node:path';
import {flag as first} from './${firstModule}';
import {flag as second} from './${secondModule}';
test('flags', () => {
  const marker = join(process.env.CARGO_TARGET_DIR, 'built');
  if (!first && second) {
    mkdirSync(process.env.CARGO_TARGET_DIR, {recursive: true});
    writeFileSync(marker, 'cached');
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0);
  }
  if (first && existsSync(marker)) assert.ok(second);
});`);
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  const report = await mutate(root, base, {prCount: 2, fileCount: 1, prMs: 40000, fileMs: 15000});
  assert.equal(report.timeout, true);
  assert.deepEqual(report.results.map(row => row.status), ['killed', 'killed']);
  assert.equal(report.viable, 2);
  assert.ok(report.ok);
  const cut = await mutate(root, base, {prCount: 2, fileCount: 1, prMs: 40000, fileMs: 2500});
  assert.equal(cut.results[0].status, 'truncated');
  assert.equal(cut.files.find(row => row.file === first.file)!.viable, 0);
  assert.ok(!cut.violations.some(violation => violation.includes(first.file)), cut.violations.join('\n'));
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

test('Go build failures and inapplicable sources are not survivors', async t => {
  const {root, base, commit} = repository(t, {
    'netd/go.mod': 'module example.test/netd\n\ngo 1.23\n', [policy]: '[]',
    'netd/example_test.go': 'package example\nimport "testing"\nfunc TestText(t *testing.T) { if Text() != "ab" { t.Fatal() } }',
  });
  commit({'netd/example.go': 'package example\nfunc Text() string {return "a" + "b"}',
    'netd/other_plan9.go': 'package example\nvar Other = true'});
  const report = await mutate(root, base);
  assert.equal(report.evidence, 'none');
  assert.deepEqual(report.results.map(row => row.status).sort(), ['unexercised', 'unviable']);
  assert.equal(report.ok, false);
  const {key} = report.results.find(row => row.status === 'unviable')!;
  writeFileSync(join(root, policy), JSON.stringify([{key, reason: 'Cannot compile'}]));
  const waived = await mutate(root, base);
  assert.ok(waived.violations.includes(`${policy}: unused equivalent ${key}`), waived.violations.join('\n'));
});

test('a changed helper is rebuilt before the planned consumer runs', async t => {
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

test('a library mutation runs only its own package, not every consumer', t => {
  const library = 'crates/library/src/lib.rs';
  const {root} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
    'crates/library/Cargo.toml': '[package]\nname="library"\nversion="0.1.0"\nedition="2021"\n',
    [library]: 'pub fn one() -> u8 { 1 }\n',
    'crates/consumer/Cargo.toml': '[package]\nname="consumer"\nversion="0.1.0"\nedition="2021"\n[dependencies]\nlibrary={path="../library"}\n',
    'crates/consumer/src/lib.rs': 'pub fn two() -> u8 { library::one() + 1 }\n',
  });
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], {cwd: root});
  assert.equal(lock.status, 0, lock.stderr.toString());
  const paths = spawnSync('git', ['ls-files', '-z', '--cached', '--others', '--exclude-standard'], {cwd: root, encoding: 'utf8'}).stdout.split('\0').filter(Boolean);
  const cargo = cargoWorkspace(root, paths);
  assert.deepEqual(rustSuite(cargo, library).checks, ['library']);
});

test('cargo test classifies a lint failure and an abort without touching the workspace target', async t => {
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
  const testsOnly = certify(root, base);
  assert.ok(!testsOnly.obligations.some(o => o.job === 'mutation'));
  assert.ok(!testsOnly.marked.includes('job:mutation'));
  const change = commit({[input]: source.replace('a > b', 'a < b')});
  const cert = certify(root, tests);
  const obligation = cert.obligations.find(o => o.job === 'mutation')!;
  assert.equal(obligation.selected, true);
  assert.equal(obligation.ran, false);
  assert.ok(cert.marked.includes(obligation.node));
  assert.deepEqual(obligation.expected, ['mutation-report']);
  const omitted = analyze(root, tests, 'HEAD', {name: 'pull_request', ref: ''});
  omitted.plan.mutation = [];
  const missing = certificate(inventory(root), omitted, schedule(omitted.plan));
  assert.ok(missing.marked.includes('job:mutation'));
  assert.equal(missing.obligations.find(o => o.job === 'mutation')?.selected, false);
  commit({[policy]: '[ ]'});
  const policyOnly = certify(root, change);
  assert.ok(policyOnly.obligations.some(o => o.job === 'mutation' && o.selected));
  assert.ok(policyOnly.marked.includes('job:mutation'));
  const analysis = analyze(root, change, 'HEAD', {name: 'merge_group', ref: '', mutationBase: tests});
  assert.ok(analysis.plan.mutation.includes(input));
  const scheduled = schedule(analysis.plan);
  const reused = certificate(inventory(root), analysis, scheduled);
  assert.ok(reused.edges.some(([from, to]) => from === `mutation-input:${input}` && to === 'job:mutation'));
  assert.ok(reused.changed.includes(`mutation-input:${input}`));
  scheduled.outputs.mutation_key = '';
  assert.throws(() => certificate(inventory(root), analysis, scheduled), /Not wired: linux mutation/);
});

test('a reused ancestor still requires mutation even when the remaining diff is tests only', t => {
  const {root, base, commit} = repository(t, {[input]: source, [unit]: weak});
  const ancestor = commit({[input]: source.replace('a > b', 'a < b')});
  commit({[unit]: strong});
  const analysis = analyze(root, ancestor, 'HEAD', {name: 'pull_request', ref: '', mutationBase: base});
  const raw = inventory(root);
  const cert = certificate(raw, analysis, schedule(analysis.plan));
  assert.ok(cert.marked.includes('job:mutation'));
  assert.ok(!cert.marked.includes('job:bundle'));
  check(root, cert);
  analysis.plan.mutation = [];
  check(root, certificate(raw, analysis, schedule(analysis.plan)), /Not selected: linux mutation/);
});

test('CI requires the original mutation base and provisions tools for changed and unchanged waivers', t => {
  const {root, base, commit} = repository(t, {[policy]: '[]'});
  const entries = ['netd/example.go', 'crates/example/src/lib.rs'].map(path => ({
    key: `${path}:${'b'.repeat(64)}:45:0:12:==→!=`, reason: 'Operands differ',
  }));
  commit({[policy]: JSON.stringify(entries)});
  const output = join(root, 'outputs');
  const env = {
    GITHUB_EVENT_NAME: 'pull_request', GITHUB_REF: 'refs/pull/1/merge', MUTATION_BASE: '',
    GITHUB_OUTPUT: output, GITHUB_STEP_SUMMARY: join(root, 'summary'), RUNNER_TEMP: root,
  };
  const previous = new Map(Object.keys(env).map(name => [name, process.env[name]]));
  t.after(() => {
    for (const [name, value] of previous) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
  });
  Object.assign(process.env, env);
  assert.throws(() => certify(root, base, true), /Missing MUTATION_BASE/);
  process.env.MUTATION_BASE = base;
  writeFileSync(join(root, 'ci-receipts.json'), '[]');
  certify(root, base, true);
  const outputs = readFileSync(output, 'utf8');
  assert.match(outputs, /^mutation_go=true$/m);
  assert.match(outputs, /^mutation_rust=true$/m);
  const merged = commit({[input]: source});
  process.env.MUTATION_BASE = merged;
  commit({[input]: source.replace('a > b', 'a < b')});
  writeFileSync(output, '');
  certify(root, merged, true);
  const unchanged = readFileSync(output, 'utf8');
  assert.match(unchanged, /^mutation_go=true$/m);
  assert.match(unchanged, /^mutation_rust=true$/m);
});
