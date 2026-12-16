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

test('expensive checks reduce a reproducible sample without invalidating unsampled reasons', async t => {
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
  assert.equal(limited.violations.some(text => text.includes('unused')), false);
  writeFileSync(join(root, unit), '');
  const untested = await mutate(root, base);
  assert.equal(untested.ok, true);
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
  assert.equal(b.justified.length, 1);
  assert.ok(b.ok);
});

test('renames and generated inputs never mutate unchanged lines', async t => {
  const old = 'desktop/app/old.ts';
  const {root, base, commit} = repository(t, {[old]: source, '.gitattributes': '*.generated.ts linguist-generated'});
  const renamed = commit({[old]: null, [input]: source, 'desktop/app/calculated.generated.ts': 'export const enabled = true;',
    'netd/example.go': '// Code generated by tool. DO NOT EDIT.\npackage example\nvar enabled = true'});
  assert.equal((await mutate(root, base)).total, 0);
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
  assert.equal(skipped.results[0].status, 'skipped');
  writeFileSync(join(root, unit), weak.replace('assert.equal(greater(3, 2), true)', 'Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0)'));
  const bounded = await mutate(root, base, {...skipped.budget, prMs: 5000, fileMs: 900});
  assert.equal(bounded.timeout, true);
  assert.equal(bounded.evidence, 'none');
  assert.equal(bounded.results[0].status, 'timeout');
  assert.ok(bounded.durationMs < 5000);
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
  assert.deepEqual(report.results.map(row => row.status), ['killed']);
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
