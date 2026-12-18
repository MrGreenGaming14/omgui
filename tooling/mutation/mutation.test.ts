import assert from 'node:assert/strict';
import {fork, spawnSync} from 'node:child_process';
import {once} from 'node:events';
import {chmodSync, cpSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, symlinkSync, utimesSync, writeFileSync} from 'node:fs';
import {delimiter, join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {cargoWorkspace} from '../verification/discovery-cargo.ts';
import {certificate, certify, schedule} from '../verification/certificate.ts';
import {inventory} from '../verification/inventory.ts';
import {analyze} from '../verification/plan.ts';
import {python} from '../verification/platforms.ts';
import {check, repository} from '../verification/repository.ts';
import {policy} from './discover.ts';
import type {Mutant} from './discover.ts';
import {mutate} from './index.ts';
import type {Progress} from './index.ts';
import {goPrewarmFiles, precompile, precompilePlan, runtimeArchive} from './precompile.ts';
import {canReuse, fitsBaseline, orderMutants, parseDepInfo, rustDocPackages} from './run.ts';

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

test('fitsBaseline only lower-bounds subsets and exact suites without smearing across shared crates', () => {
  const wide = {file: 'crates/omgui-app/src/lib.rs', checks: ['omgui-app', 'omgui-app-node'], total: 1, sampled: 1, viable: 1, costMs: 6000, elapsedMs: 19000};
  const sibling = {...wide, file: 'crates/omgui-models/src/lib.rs', checks: ['omgui-models', 'omgui-app-node'], sampled: 0, viable: 0, costMs: 0, elapsedMs: 0};
  const leaf = {...wide, file: 'crates/omgui-app-node/src/lib.rs', checks: ['omgui-app-node'], sampled: 0, viable: 0, costMs: 0, elapsedMs: 0};
  const superset = {...wide, file: 'crates/omgui-core/src/lib.rs', checks: ['omgui-core', 'omgui-app-node'], sampled: 0, viable: 0, costMs: 0, elapsedMs: 0};
  const desktop = {...wide, file: 'desktop/app/shared.ts', checks: ['omgui-app-node'], sampled: 0, viable: 0, costMs: 0, elapsedMs: 0};
  const empty = {...wide, file: 'crates/empty/src/lib.rs', checks: [] as string[]};
  const reports = new Map([wide, sibling, leaf, superset, desktop, empty].map(report => [report.file, report]));
  const wideKilled = {key: 'a', line: 1, file: wide.file, durationMs: 19000, status: 'killed' as const};
  assert.equal(fitsBaseline(sibling, reports, [wideKilled], 11000), true);
  assert.equal(sibling.costMs, 0);
  assert.equal(fitsBaseline(leaf, reports, [wideKilled], 11000), true);
  assert.equal(leaf.costMs, 0);
  assert.equal(fitsBaseline(wide, reports, [wideKilled], 19001), true);
  assert.equal(fitsBaseline(wide, reports, [{...wideKilled, status: 'timeout'}], 11000), true);
  assert.equal(fitsBaseline(wide, reports, [{key: 'e', line: 1, file: empty.file, durationMs: 19000, status: 'killed'}], 11000), true);
  assert.equal(fitsBaseline(desktop, reports, [{key: 'l', line: 1, file: leaf.file, durationMs: 15000, status: 'killed'}], 11000), true);
  const leafTruncated = {key: 'b', line: 1, file: leaf.file, durationMs: 15000, status: 'truncated' as const};
  assert.equal(fitsBaseline(superset, reports, [leafTruncated], 11000), false);
  assert.equal(superset.costMs, 15000);
  assert.equal(fitsBaseline(superset, reports, [{...leafTruncated, status: 'survived', durationMs: 22000}], 11000), false);
  assert.equal(superset.costMs, 22000);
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
  assert.equal(cut.truncated, 1);
  assert.equal(cut.sampled, 1);
  assert.equal(cut.unsampled, cut.total - cut.sampled);
  assert.equal(cut.sampled + cut.truncated, cut.results.length);
  assert.equal(cut.files.find(row => row.file === first.file)!.sampled, 0);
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

test('Cargo rebuilds the restored baseline after a killed mutant even when build timestamps tie', async t => {
  const file = 'crates/consumer/src/lib.rs';
  const {root, base, commit} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
    'crates/consumer/Cargo.toml': '[package]\nname="consumer"\nversion="0.1.0"\nedition="2021"\n[lib]\ndoctest=false\n',
    [file]: '',
  });
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], {cwd: root});
  assert.equal(lock.status, 0, lock.stderr.toString());
  commit({[file]: `pub fn enabled() -> bool { true }
#[test] fn check() { assert!(enabled()); }`});
  const tick = new Date(Date.now() + 60_000);
  utimesSync(join(root, file), tick, tick);
  const target = join(root, 'target');
  const budget = {prCount: 1, fileCount: 1, prMs: 60_000, fileMs: 45_000};
  const worker = fork(new URL('./worker.ts', import.meta.url), [root, base, root, JSON.stringify(budget), String(Date.now() + budget.prMs)], {
    cwd: fileURLToPath(new URL('../../desktop/', import.meta.url)), execArgv: ['--import', 'tsx'],
    env: {...process.env, OMGUI_MUTATION_TARGET: target, OMGUI_MUTATION_RUNTIME: undefined},
  });
  let report: Progress | undefined;
  worker.on('message', (state: Progress) => { report = state; });
  await once(worker, 'close');
  assert.equal(report?.results?.[0]?.status, 'killed', report?.error);
  for (const entry of readdirSync(target, {recursive: true, withFileTypes: true})) {
    if (entry.isFile()) utimesSync(join(entry.parentPath, entry.name), tick, tick);
  }
  const baseline = spawnSync('cargo', ['test', '--locked', '--lib'], {
    cwd: join(root, 'repo'), env: {...process.env, CARGO_TARGET_DIR: target}, encoding: 'utf8',
  });
  assert.equal(baseline.status, 0, baseline.stderr + baseline.stdout);
});

test('Rust mutations stop at the first kill in dependency order and survivors reach every consumer', async t => {
  const library = 'crates/library/src/lib.rs';
  const {root, base, commit} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
    'crates/library/Cargo.toml': '[package]\nname="library"\nversion="0.1.0"\nedition="2021"\n',
    [library]: '',
    'crates/consumer/Cargo.toml': '[package]\nname="consumer"\nversion="0.1.0"\nedition="2021"\n[dependencies]\nlibrary={path="../library"}\n',
    'crates/consumer/src/lib.rs': 'pub use library::enabled;',
    'crates/consumer/tests/near.rs': '#[test] fn near() { assert!(library::enabled()); }',
    'crates/app/Cargo.toml': '[package]\nname="app"\nversion="0.1.0"\nedition="2021"\n[dependencies]\nconsumer={path="../consumer"}\n',
    'crates/app/src/lib.rs': '',
    'crates/app/tests/far.rs': '#[test] fn far() { panic!("must not run after a kill"); }',
  });
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], {cwd: root});
  assert.equal(lock.status, 0, lock.stderr.toString());
  commit({[library]: 'pub fn enabled() -> bool { true }\n#[test] fn local() { assert!(enabled()); }'});
  const local = await mutate(root, base);
  assert.deepEqual(local.files[0].checks, ['library']);
  assert.deepEqual(local.results.map(row => [row.status, row.check]), [['killed', 'library']]);
  commit({[library]: 'pub fn enabled() -> bool { true }'});
  const near = await mutate(root, base);
  assert.deepEqual(near.files[0].checks, ['library', 'consumer']);
  assert.deepEqual(near.results.map(row => [row.status, row.check]), [['killed', 'consumer']]);
  commit({
    'crates/consumer/tests/near.rs': '#[test] fn near() { let _ = library::enabled(); }',
    'crates/app/tests/far.rs': '#[test] fn far() { assert!(consumer::enabled()); }',
  });
  const far = await mutate(root, base);
  assert.deepEqual(far.files[0].checks, ['library', 'consumer', 'app']);
  assert.deepEqual(far.results.map(row => [row.status, row.check]), [['killed', 'app']]);
  commit({'crates/app/tests/far.rs': '#[test] fn far() { let _ = consumer::enabled(); }'});
  const survivor = await mutate(root, base);
  assert.deepEqual(survivor.files[0].checks, ['library', 'consumer', 'app']);
  assert.deepEqual(survivor.results.map(row => row.status), ['survived']);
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

test('canReuse requires archived coverage of packages, stub, and netd', () => {
  assert.equal(canReuse(undefined, {packages: ['omgui-app']}), false);
  assert.equal(canReuse({packages: 'all', stub: false, netd: false}, {packages: ['omgui-app', 'omgui-app-node']}), true);
  assert.equal(canReuse({packages: 'all', stub: false, netd: false}, {packages: 'all'}), true);
  assert.equal(canReuse({packages: ['omgui-app', 'omgui-app-node', 'omgui-models'], stub: true, netd: true}, {packages: ['omgui-app', 'omgui-app-node']}), true);
  assert.equal(canReuse({packages: ['omgui-app', 'omgui-app-node'], stub: false, netd: false}, {packages: ['omgui-app', 'omgui-other']}), false);
  assert.equal(canReuse({packages: ['omgui-app'], stub: false, netd: false}, {packages: 'all'}), false);
  assert.equal(canReuse({packages: 'all', stub: false, netd: true}, {packages: ['omgui-app'], stub: true}), false);
  assert.equal(canReuse({packages: 'all', stub: true, netd: false}, {packages: ['omgui-app'], netd: true}), false);
});

test('reuse skips baseline and runs nextest for all and strict-subset archives, but not uncovered packages', async t => {
  const file = 'crates/alpha/src/lib.rs';
  const {root, base, commit} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
    'crates/alpha/Cargo.toml': '[package]\nname="alpha"\nversion="0.1.0"\nedition="2021"\n',
    'crates/beta/Cargo.toml': '[package]\nname="beta"\nversion="0.1.0"\nedition="2021"\n',
    'crates/beta/src/lib.rs': 'pub fn b() -> bool { true }',
    [file]: '',
  });
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], {cwd: root});
  assert.equal(lock.status, 0, lock.stderr.toString());
  commit({
    [file]: `pub fn equal(n: u8) -> bool { n == 1 }
pub fn unused(n: u8) -> bool { n == 1 }
#[test] fn check() {
    if let Some(log) = std::env::var_os("MUTATION_TEST_LOG") {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
        let runner = if std::env::var_os("NEXTEST").is_some() { "nextest" } else { "cargo" };
        writeln!(f, "{runner}").unwrap();
    }
    assert!(equal(1));
}`,
  });
  const log = join(root, 'runs.log');
  const archive = join(root, 'runtime');
  mkdirSync(archive, {recursive: true});
  const originalArchive = process.env.OMGUI_MUTATION_RUNTIME;
  const originalLog = process.env.MUTATION_TEST_LOG;
  t.after(() => {
    if (originalArchive === undefined) delete process.env.OMGUI_MUTATION_RUNTIME;
    else process.env.OMGUI_MUTATION_RUNTIME = originalArchive;
    if (originalLog === undefined) delete process.env.MUTATION_TEST_LOG;
    else process.env.MUTATION_TEST_LOG = originalLog;
  });
  const expectedRunner = spawnSync('cargo', ['nextest', '--version']).status === 0 ? 'nextest' : 'cargo';
  process.env.OMGUI_MUTATION_RUNTIME = archive;
  process.env.MUTATION_TEST_LOG = log;
  writeFileSync(join(archive, 'plan.json'), JSON.stringify({packages: 'all', netd: false, stub: false}));
  const allReport = await mutate(root, base, {prCount: 12, fileCount: 12, prMs: 60000, fileMs: 45000});
  assert.ok(allReport.results.some(row => row.status === 'killed'));
  assert.ok(allReport.results.some(row => row.status === 'survived'));
  const allRuns = readFileSync(log, 'utf8').trim().split('\n');
  assert.equal(allRuns.length, allReport.results.length);
  assert.ok(allRuns.every(line => line === expectedRunner));
  writeFileSync(log, '');
  writeFileSync(join(archive, 'plan.json'), JSON.stringify({packages: ['alpha', 'beta'], netd: false, stub: false}));
  const subsetReport = await mutate(root, base, {prCount: 12, fileCount: 12, prMs: 60000, fileMs: 45000});
  assert.ok(subsetReport.results.some(row => row.status === 'killed'));
  assert.ok(subsetReport.results.some(row => row.status === 'survived'));
  const subsetRuns = readFileSync(log, 'utf8').trim().split('\n');
  assert.equal(subsetRuns.length, subsetReport.results.length);
  assert.ok(subsetRuns.every(line => line === expectedRunner));
  writeFileSync(log, '');
  writeFileSync(join(archive, 'plan.json'), JSON.stringify({packages: ['beta'], netd: false, stub: false}));
  const uncoveredReport = await mutate(root, base, {prCount: 12, fileCount: 12, prMs: 60000, fileMs: 45000});
  const uncoveredRuns = readFileSync(log, 'utf8').trim().split('\n');
  assert.equal(uncoveredRuns.length, uncoveredReport.results.length + 1);
  assert.ok(uncoveredRuns.every(line => line === expectedRunner));
});

test('scoped mutation runs keep features enabled by other precompiled packages', async t => {
  const file = 'crates/owner/src/lib.rs';
  const {root, base, commit} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n[profile.ci]\ninherits = "dev"\n',
    'crates/shared/Cargo.toml': '[package]\nname="shared"\nversion="0.1.0"\nedition="2021"\n[features]\nextra=[]\n',
    'crates/shared/src/lib.rs': 'pub fn enabled() -> bool { cfg!(feature = "extra") }',
    'crates/owner/Cargo.toml': '[package]\nname="owner"\nversion="0.1.0"\nedition="2021"\n[dependencies]\nshared={path="../shared"}\n',
    [file]: '',
    'crates/consumer/Cargo.toml': '[package]\nname="consumer"\nversion="0.1.0"\nedition="2021"\n[dependencies]\nowner={path="../owner"}\nshared={path="../shared",features=["extra"]}\n',
    'crates/consumer/src/lib.rs': '#[test] fn later() { panic!("must stop at owner"); }',
  });
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], {cwd: root});
  assert.equal(lock.status, 0, lock.stderr.toString());
  commit({[file]: 'pub fn check() -> bool { true }\n#[test] fn local() { assert!(shared::enabled() && check()); }'});
  const previous = process.env.OMGUI_MUTATION_TARGET;
  t.after(() => {
    if (previous === undefined) delete process.env.OMGUI_MUTATION_TARGET;
    else process.env.OMGUI_MUTATION_TARGET = previous;
  });
  process.env.OMGUI_MUTATION_TARGET = join(root, 'target');
  precompile(root, base);
  const report = await mutate(root, base);
  assert.deepEqual(report.results.map(row => [row.status, row.check]), [['killed', 'owner']]);
});

test('precompilePlan batches all Rust suites in one Cargo invocation and tracks stub/netd/runtimeArchive', t => {
  const {root} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
    'crates/omgui-ci-features/Cargo.toml': '[package]\nname="omgui-ci-features"\nversion="0.1.0"\nedition="2021"\n',
    'crates/omgui-ci-features/src/lib.rs': 'pub fn ci() {}',
    'crates/omgui-sandbox-stub/Cargo.toml': '[package]\nname="omgui-sandbox-stub"\nversion="0.1.0"\nedition="2021"\n[dependencies]\nstub-dep = { path = "../stub-dep" }\n',
    'crates/omgui-sandbox-stub/src/main.rs': 'fn main() {}',
    'crates/stub-dep/Cargo.toml': '[package]\nname="stub-dep"\nversion="0.1.0"\nedition="2021"\n',
    'crates/stub-dep/src/lib.rs': 'pub fn helper() {}',
    'crates/alpha/Cargo.toml': '[package]\nname="alpha"\nversion="0.1.0"\nedition="2021"\n',
    'crates/alpha/src/lib.rs': 'pub fn a() {}',
    'crates/alpha/src/extra.rs': 'pub fn b() {}',
    'crates/alpha/tests/it.rs': '#[test] fn t() {}',
    'crates/beta/Cargo.toml': '[package]\nname="beta"\nversion="0.1.0"\nedition="2021"\n',
    'crates/beta/src/lib.rs': 'pub const STUB: &str = "omgui-sandbox-stub";',
    'crates/gamma/Cargo.toml': '[package]\nname="gamma"\nversion="0.1.0"\nedition="2021"\n',
    'crates/gamma/src/lib.rs': 'pub const NETD: &str = "OMGUI_NETD";',
  });
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], {cwd: root});
  assert.equal(lock.status, 0, lock.stderr.toString());
  const paths = [
    'Cargo.toml',
    'crates/omgui-ci-features/Cargo.toml', 'crates/omgui-ci-features/src/lib.rs',
    'crates/omgui-sandbox-stub/Cargo.toml', 'crates/omgui-sandbox-stub/src/main.rs',
    'crates/stub-dep/Cargo.toml', 'crates/stub-dep/src/lib.rs',
    'crates/alpha/Cargo.toml', 'crates/alpha/src/lib.rs', 'crates/alpha/src/extra.rs', 'crates/alpha/tests/it.rs',
    'crates/beta/Cargo.toml', 'crates/beta/src/lib.rs',
    'crates/gamma/Cargo.toml', 'crates/gamma/src/lib.rs',
  ];
  const cargo = cargoWorkspace(root, paths);
  assert.deepEqual(
    precompilePlan(cargo, ['desktop/app/a.ts', 'netd/a.go', 'crates/alpha/tests/it.rs']),
    {packages: [], stub: false, netd: false},
  );
  assert.deepEqual(
    precompilePlan(cargo, ['crates/alpha/src/lib.rs', 'crates/alpha/src/extra.rs', 'crates/beta/src/lib.rs', 'crates/gamma/src/lib.rs']),
    {packages: ['-p', 'alpha', '-p', 'beta', '-p', 'gamma', '-p', 'omgui-ci-features'], stub: true, netd: true},
  );
  assert.deepEqual(
    precompilePlan(cargo, ['crates/beta/src/lib.rs', 'crates/gamma/src/lib.rs'], {stub: true, netd: true}),
    {packages: ['-p', 'beta', '-p', 'gamma', '-p', 'omgui-ci-features'], stub: false, netd: false},
  );
  assert.deepEqual(
    precompilePlan(cargo, ['crates/beta/src/lib.rs', 'crates/stub-dep/src/lib.rs'], {stub: true, netd: true}),
    {packages: ['-p', 'beta', '-p', 'stub-dep', '-p', 'omgui-sandbox-stub', '-p', 'omgui-ci-features'], stub: true, netd: false},
  );
  assert.deepEqual(
    precompilePlan(cargo, ['crates/omgui-ci-features/src/lib.rs']),
    {packages: ['-p', 'omgui-ci-features'], stub: false, netd: false},
  );
  const archive = join(root, 'archive');
  assert.deepEqual(runtimeArchive(archive), {});
  mkdirSync(archive, {recursive: true});
  writeFileSync(join(archive, 'plan.json'), JSON.stringify({stub: true, netd: true}));
  assert.deepEqual(runtimeArchive(archive), {stub: false, netd: false});
  const exe = process.platform === 'win32' ? '.exe' : '';
  writeFileSync(join(archive, `omgui-sandbox-stub${exe}`), '');
  writeFileSync(join(archive, `omgui-netd${exe}`), '');
  assert.deepEqual(runtimeArchive(archive), {stub: true, netd: true});
  const target = join(root, 'target');
  mkdirSync(join(target, 'ci'), {recursive: true});
  mkdirSync(join(target, 'backend-runtime'), {recursive: true});
  writeFileSync(join(target, 'ci', `omgui-sandbox-stub${exe}`), '');
  writeFileSync(join(target, 'backend-runtime', `omgui-netd${exe}`), '');
  assert.deepEqual(runtimeArchive(undefined, target, ['crates/alpha/src/lib.rs']), {stub: true, netd: true});
  assert.deepEqual(runtimeArchive(undefined, target, ['Cargo.toml']), {stub: false, netd: true});
  assert.deepEqual(runtimeArchive(undefined, target, ['netd/cmd/omgui-netd/main.go']), {stub: true, netd: false});
});

test('orderMutants interleaves files in deterministic round-robin order', async t => {
  const mutant = (file: string, n: number): Mutant => ({
    key: `${file}:${'a'.repeat(64)}:${n}:0:1:true→false`,
    file,
    line: n,
    start: n,
    end: n + 1,
    replacement: 'false',
  });
  const sample = [
    mutant('desktop/app/a.ts', 1),
    mutant('desktop/app/a.ts', 2),
    mutant('desktop/app/a.ts', 3),
    mutant('desktop/app/b.ts', 1),
    mutant('desktop/app/b.ts', 2),
    mutant('desktop/app/c.ts', 1),
  ];
  const ordered = orderMutants(sample);
  assert.equal(ordered.length, 6);
  assert.equal(new Set(ordered.slice(0, 3).map(row => row.file)).size, 3);
  assert.equal(new Set(ordered.slice(3, 5).map(row => row.file)).size, 2);
  assert.equal(ordered[5].file, 'desktop/app/a.ts');
  assert.deepEqual(orderMutants([...sample].reverse()), ordered);
  const {root, base, commit} = repository(t, {
    [policy]: '[]',
    'desktop/app/first.test.ts': `import {test} from 'node:test'; import assert from 'node:assert/strict'; import {a, b, c} from './first.ts'; test('first', () => assert.ok(a && b && c));`,
    'desktop/app/second.test.ts': `import {test} from 'node:test'; import assert from 'node:assert/strict'; import {a, b, c} from './second.ts'; test('second', () => assert.ok(a && b && c));`,
  });
  commit({
    'desktop/app/first.ts': 'export const a = true;\nexport const b = true;\nexport const c = true;\n',
    'desktop/app/second.ts': 'export const a = true;\nexport const b = true;\nexport const c = true;\n',
  });
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  const report = await mutate(root, base, {prCount: 2, fileCount: 4, prMs: 30000, fileMs: 15000});
  assert.equal(report.ok, true);
  assert.equal(report.sampled, 2);
  assert.equal(new Set(report.results.map(row => row.file)).size, 2);
});

test('sampled, unsampled, and truncated counts remain consistent across partial truncation and resume', async t => {
  const {root, base, commit} = repository(t, {
    [policy]: '[]',
    'desktop/app/slow.test.ts': `import {test} from 'node:test';
import assert from 'node:assert/strict';
import {flag} from './slow.ts';
test('slow', () => {
  if (!flag) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 3000);
  assert.ok(flag);
});`,
    'desktop/app/fast.test.ts': `import {test} from 'node:test';
import assert from 'node:assert/strict';
import {flag} from './fast.ts';
test('fast', () => assert.ok(flag));`,
  });
  commit({
    'desktop/app/slow.ts': 'export const flag = true;',
    'desktop/app/fast.ts': 'export const flag = true;',
  });
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  const report = await mutate(root, base, {prCount: 4, fileCount: 4, prMs: 20000, fileMs: 1800});
  assert.equal(report.ok, true);
  assert.equal(report.truncated, 1);
  assert.equal(report.sampled, 1);
  assert.equal(report.sampled, report.files.reduce((sum, file) => sum + file.sampled, 0));
  assert.equal(report.unsampled, report.total - report.sampled);
  assert.equal(report.sampled + report.truncated, report.results.length);
  assert.equal(report.files.find(file => file.file === 'desktop/app/slow.ts')!.sampled, 0);
  assert.equal(report.files.find(file => file.file === 'desktop/app/fast.ts')!.sampled, 1);
});

test('nextest preserves doctest mutant kills and falls back to cargo test when nextest is absent', async t => {
  const file = 'crates/doconly/src/lib.rs';
  const {root, base, commit} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
    'crates/doconly/Cargo.toml': '[package]\nname="doconly"\nversion="0.1.0"\nedition="2021"\n',
    [file]: '',
  });
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], {cwd: root});
  assert.equal(lock.status, 0, lock.stderr.toString());
  commit({
    [file]: `/// \`\`\`
/// assert!(doconly::positive(1));
/// assert!(!doconly::positive(0));
/// \`\`\`
pub fn positive(n: i32) -> bool {
    n > 0
}`,
  });
  const originalPath = process.env.PATH ?? '';
  t.after(() => {
    process.env.PATH = originalPath;
  });
  const nextestReport = await mutate(root, base, {prCount: 12, fileCount: 12, prMs: 60000, fileMs: 45000});
  assert.equal(nextestReport.ok, true);
  assert.ok(nextestReport.results.length > 0);
  assert.ok(nextestReport.results.every(row => row.status === 'killed'));
  const exe = process.platform === 'win32' ? '.exe' : '';
  const withoutNextest = originalPath
    .split(delimiter)
    .filter(dir => dir && (!existsSync(join(dir, `cargo-nextest${exe}`)) || existsSync(join(dir, `cargo${exe}`))))
    .join(delimiter);
  process.env.PATH = withoutNextest;
  if (spawnSync('cargo', ['nextest', '--version'], {env: process.env}).status !== 0) {
    const fallbackReport = await mutate(root, base, {prCount: 12, fileCount: 12, prMs: 60000, fileMs: 45000});
    assert.equal(fallbackReport.ok, true);
    assert.deepEqual(fallbackReport.results.map(row => row.status), nextestReport.results.map(row => row.status));
  }
});

test('OMGUI_MUTATION_TARGET reuses prebuilt backend-runtime netd and ci stub without rebuilding', async t => {
  if (process.platform === 'win32') return;
  const file = 'crates/consumer/src/lib.rs';
  const stubFile = 'crates/omgui-sandbox-stub/src/main.rs';
  const {root, base, commit} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n[profile.ci]\ninherits = "dev"\n',
    'crates/omgui-sandbox-stub/Cargo.toml': '[package]\nname="omgui-sandbox-stub"\nversion="0.1.0"\nedition="2021"\n',
    [stubFile]: 'fn main() { println!("rebuilt"); }',
    'crates/consumer/Cargo.toml': '[package]\nname="consumer"\nversion="0.1.0"\nedition="2021"\n',
    [file]: '',
  });
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], {cwd: root});
  assert.equal(lock.status, 0, lock.stderr.toString());
  commit({
    [file]: `pub fn check(n: u8) -> bool { n == 1 }
#[test] fn uses_prebuilt_runtime() {
    let stub = std::env::var("OMGUI_SANDBOX_STUB").expect("omgui-sandbox-stub");
    let out = std::process::Command::new(stub).output().unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "prebuilt-stub");
    let netd = std::env::var("OMGUI_NETD").expect("OMGUI_NETD");
    assert_eq!(std::fs::read_to_string(netd).unwrap().trim(), "prebuilt-netd");
    assert!(check(1));
    assert!(!check(2));
}`,
  });
  const target = join(root, 'shared-target');
  mkdirSync(join(target, 'ci'), {recursive: true});
  mkdirSync(join(target, 'backend-runtime'), {recursive: true});
  const stubBin = join(target, 'ci', 'omgui-sandbox-stub');
  writeFileSync(stubBin, '#!/bin/sh\necho prebuilt-stub\n');
  chmodSync(stubBin, 0o755);
  writeFileSync(join(target, 'backend-runtime', 'omgui-netd'), 'prebuilt-netd\n');
  const originalTarget = process.env.OMGUI_MUTATION_TARGET;
  t.after(() => {
    if (originalTarget === undefined) delete process.env.OMGUI_MUTATION_TARGET;
    else process.env.OMGUI_MUTATION_TARGET = originalTarget;
  });
  process.env.OMGUI_MUTATION_TARGET = target;
  const report = await mutate(root, base, {prCount: 12, fileCount: 12, prMs: 60000, fileMs: 45000});
  assert.equal(report.ok, true);
  assert.ok(report.results.length > 0);
  assert.ok(report.results.every(row => row.status === 'killed'));
});

test('rustDocPackages retains cdylib feature unification while omitting bin-only crates', async t => {
  const docInfo = {
    doctest: new Set(['omgui-app']),
    library: new Set(['omgui-app', 'omgui-app-node', 'omgui-ci-features']),
  };
  assert.deepEqual(rustDocPackages(['omgui-app-node', 'omgui-sandbox-stub'], docInfo, true), []);
  assert.deepEqual(
    rustDocPackages(['omgui-app', 'omgui-app-node', 'omgui-sandbox-stub'], docInfo, true),
    ['-p', 'omgui-app', '-p', 'omgui-app-node', '-p', 'omgui-ci-features'],
  );
  assert.deepEqual(
    rustDocPackages(['omgui-app', 'omgui-ci-features'], docInfo, true),
    ['-p', 'omgui-app', '-p', 'omgui-ci-features'],
  );
  const file = 'crates/app/src/lib.rs';
  const {root, base, commit} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
    'crates/shared/Cargo.toml': '[package]\nname="shared"\nversion="0.1.0"\nedition="2021"\n[features]\nextra = []\n',
    'crates/shared/src/lib.rs': 'pub fn enabled() -> bool { cfg!(feature = "extra") }',
    'crates/node-addon/Cargo.toml': '[package]\nname="node-addon"\nversion="0.1.0"\nedition="2021"\n[lib]\ncrate-type = ["cdylib"]\n[dependencies]\napp = { path = "../app" }\nshared = { path = "../shared", features = ["extra"] }\n',
    'crates/node-addon/src/lib.rs': 'pub fn addon() -> bool { shared::enabled() && app::check(1) }',
    'crates/helper-bin/Cargo.toml': '[package]\nname="helper-bin"\nversion="0.1.0"\nedition="2021"\n[dependencies]\napp = { path = "../app" }\n',
    'crates/helper-bin/src/main.rs': 'fn main() { let _ = app::check(1); }',
    'crates/app/Cargo.toml': '[package]\nname="app"\nversion="0.1.0"\nedition="2021"\n[dependencies]\nshared = { path = "../shared" }\n',
    [file]: '',
  });
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], {cwd: root});
  assert.equal(lock.status, 0, lock.stderr.toString());
  commit({
    [file]: `/// \`\`\`
/// assert!(app::check(1) && shared::enabled());
/// assert!(!app::check(0));
/// \`\`\`
pub fn check(n: u8) -> bool { n == 1 }`,
  });
  const report = await mutate(root, base, {prCount: 12, fileCount: 12, prMs: 60000, fileMs: 45000});
  assert.equal(report.ok, true);
  assert.ok(report.results.length > 0);
  assert.ok(report.results.every(row => row.status === 'killed'));
});

test('unmeasuredMutant does not learn a fail-fast timeout from a fast killed mutant', async t => {
  const fastFile = 'crates/timing/src/fast.rs';
  const slowFile = 'crates/timing/src/slow.rs';
  const {root, base, commit} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
    'crates/timing/Cargo.toml': '[package]\nname="timing"\nversion="0.1.0"\nedition="2021"\n',
    'crates/timing/src/lib.rs': `pub mod fast;
pub mod slow;
#[test] fn fast_then_slow() {
    assert!(fast::check(1));
    assert!(!fast::check(2));
    std::thread::sleep(std::time::Duration::from_millis(6200));
}`,
    [fastFile]: '',
    [slowFile]: '',
  });
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], {cwd: root});
  assert.equal(lock.status, 0, lock.stderr.toString());
  commit({
    [fastFile]: 'pub fn check(n: u8) -> bool { n == 1 }',
    [slowFile]: 'pub fn check(n: u8) -> bool { n == 1 }',
  });
  const archive = join(root, 'runtime');
  mkdirSync(archive, {recursive: true});
  writeFileSync(join(archive, 'plan.json'), JSON.stringify({packages: ['timing'], netd: false, stub: false}));
  const originalArchive = process.env.OMGUI_MUTATION_RUNTIME;
  t.after(() => {
    if (originalArchive === undefined) delete process.env.OMGUI_MUTATION_RUNTIME;
    else process.env.OMGUI_MUTATION_RUNTIME = originalArchive;
  });
  process.env.OMGUI_MUTATION_RUNTIME = archive;
  const report = await mutate(root, base, {prCount: 2, fileCount: 1, prMs: 40000, fileMs: 25000});
  assert.equal(report.results.find(row => row.file === fastFile)?.status, 'killed');
  assert.equal(report.results.find(row => row.file === slowFile)?.status, 'survived');
});

test('parseDepInfo handles escaped source paths and continuations', () => {
  const deps = new Set<string>();
  parseDepInfo(
    [
      'target/ci/deps/pkg-123.d: crates/a/src/lib.rs \\',
      '  crates/a/src/with\\ space.rs C:\\repo\\crates\\a\\src\\win.rs',
      'crates/a/src/lib.rs:',
    ].join('\n'),
    p => p.replaceAll('\\', '/').replace(/^C:\/repo\//, ''),
    deps,
  );
  assert.deepEqual([...deps].sort(), ['crates/a/src/lib.rs', 'crates/a/src/win.rs', 'crates/a/src/with space.rs']);
});

test('inactive Rust files are not attempted or counted as tested or equivalent', async t => {
  const fsFile = 'crates/folder/src/fs.rs';
  const activeFile = 'crates/folder/src/fs/active.rs';
  const otherFile = 'crates/folder/src/fs/other.rs';
  const fsSource = `#[cfg(not(target_os = "plan9"))]
#[path = "fs/active.rs"]
mod platform;
#[cfg(target_os = "plan9")]
#[path = "fs/other.rs"]
mod platform;
pub fn read(n: u8) -> bool { platform::enabled(n) }
#[test] fn checks_active_platform() {
    if let Some(log) = std::env::var_os("MUTATION_TEST_LOG") {
        std::fs::write(log, "ran").unwrap();
    }
    assert!(read(1));
    assert!(!read(0));
}`;
  const {root, base, commit} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
    'crates/folder/Cargo.toml': '[package]\nname="folder"\nversion="0.1.0"\nedition="2021"\n',
    'crates/folder/src/lib.rs': 'pub mod fs;\n',
    [fsFile]: fsSource,
    [activeFile]: 'pub fn enabled(n: u8) -> bool { n != 0 }\n',
    [otherFile]: 'pub fn enabled(n: u8) -> bool { n == 2 }\n',
    [policy]: '[]',
  });
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], {cwd: root});
  assert.equal(lock.status, 0, lock.stderr.toString());
  const log = join(root, 'rust-runs.log');
  const originalLog = process.env.MUTATION_TEST_LOG;
  t.after(() => {
    if (originalLog === undefined) delete process.env.MUTATION_TEST_LOG;
    else process.env.MUTATION_TEST_LOG = originalLog;
  });
  process.env.MUTATION_TEST_LOG = log;
  const onlyOther = commit({[otherFile]: 'pub fn enabled(n: u8) -> bool { n == 3 }\n'});
  const inactiveOnly = await mutate(root, base, {prCount: 12, fileCount: 12, prMs: 60000, fileMs: 45000});
  assert.equal(existsSync(log), false);
  assert.equal(inactiveOnly.ok, false);
  assert.equal(inactiveOnly.evidence, 'none');
  assert.equal(inactiveOnly.viable, 0);
  assert.equal(inactiveOnly.sampled, 0);
  assert.equal(inactiveOnly.survivors, 0);
  assert.ok(inactiveOnly.inactive > 0);
  assert.equal(inactiveOnly.inactive, inactiveOnly.results.length);
  assert.ok(inactiveOnly.results.every(row => row.status === 'inactive'));
  assert.deepEqual(inactiveOnly.files.find(file => file.file === otherFile)?.checks, []);
  writeFileSync(join(root, policy), JSON.stringify([{key: inactiveOnly.results[0].key, reason: 'Inactive target'}]));
  const waived = await mutate(root, base, {prCount: 12, fileCount: 12, prMs: 60000, fileMs: 45000});
  assert.ok(waived.violations.includes(`${policy}: unused equivalent ${inactiveOnly.results[0].key}`), waived.violations.join('\n'));
  writeFileSync(join(root, policy), '[]');
  commit({
    [activeFile]: 'pub fn enabled(n: u8) -> bool { n == 1 }\n',
    [otherFile]: 'pub fn enabled(n: u8) -> bool { n == 4 }\n',
  });
  const mixed = await mutate(root, onlyOther, {prCount: 12, fileCount: 12, prMs: 60000, fileMs: 45000});
  assert.equal(mixed.ok, true, mixed.violations.join('\n'));
  assert.equal(mixed.evidence, 'exercised');
  assert.equal(mixed.survivors, 0);
  assert.ok(mixed.viable > 0);
  assert.ok(mixed.inactive > 0);
  assert.ok(mixed.results.filter(row => row.file === activeFile).every(row => row.status === 'killed'));
  assert.ok(mixed.results.filter(row => row.file === otherFile).every(row => row.status === 'inactive'));
});

test('ci_go prewarm compiles Go test suites without running tests and preserves GOCACHE across sandboxes', async t => {
  assert.deepEqual(
    goPrewarmFiles(['netd/internal/p2p/service.go', 'netd/internal/p2p/bridge.go', 'netd/internal/p2p/service_test.go', 'crates/a/src/lib.rs']),
    ['netd/internal/p2p/bridge.go', 'netd/internal/p2p/service.go'],
  );
  const service = 'netd/internal/p2p/service.go';
  const bridge = 'netd/internal/p2p/bridge.go';
  const {root, base, commit} = repository(t, {
    'netd/go.mod': 'module example.test/netd\n\ngo 1.23\n',
    [policy]: '[]',
    [service]: 'package p2p\nfunc ServiceCheck(n int) bool { return n == 1 }\n',
    [bridge]: 'package p2p\nfunc BridgeCheck(n int) bool { return n == 2 }\n',
    'netd/internal/p2p/service_test.go': `package p2p
import (
\t"os"
\t"testing"
)
func init() {
\tif os.Getenv("PREWARM_FORBIDDEN") != "" {
\t\tpanic("prewarm executed test binary init")
\t}
}
func TestServiceAndBridge(t *testing.T) {
\tif !ServiceCheck(1) || ServiceCheck(2) || !BridgeCheck(2) || BridgeCheck(1) {
\t\tt.Fatal("unexpected result")
\t}
}
`,
    'netd/cmd/omgui-netd/main.go': 'package main\nimport "example.test/netd/internal/p2p"\nfunc ready() bool { return p2p.ServiceCheck(1) && p2p.BridgeCheck(2) }\nfunc main() {}\n',
    'netd/cmd/omgui-netd/main_test.go': 'package main\nimport "testing"\nfunc TestReady(t *testing.T) { if !ready() { t.Fatal() } }\n',
  });
  commit({
    [service]: 'package p2p\nfunc ServiceCheck(n int) bool { return n == 1 && true }\n',
    [bridge]: 'package p2p\nfunc BridgeCheck(n int) bool { return n == 2 && true }\n',
  });
  const gocache = join(root, 'gocache');
  mkdirSync(gocache, {recursive: true});
  const originalCache = process.env.GOCACHE;
  t.after(() => {
    if (originalCache === undefined) delete process.env.GOCACHE;
    else process.env.GOCACHE = originalCache;
  });
  process.env.GOCACHE = gocache;
  const daemon = fileURLToPath(new URL('../../.github/ci/ci_go.py', import.meta.url));
  const prewarm = spawnSync(python, [daemon, 'prewarm', service, bridge], {
    cwd: root,
    env: {...process.env, GOCACHE: gocache, PREWARM_FORBIDDEN: '1'},
    encoding: 'utf8',
  });
  assert.equal(prewarm.status, 0, prewarm.stderr + prewarm.stdout);
  const copy = join(root, 'copy');
  cpSync(join(root, 'netd'), join(copy, 'netd'), {recursive: true});
  const listed = spawnSync('go', ['list', '-race', '-trimpath', '-buildvcs=false', '-tags', 'omgui_netd_test', '-json=ImportPath,Stale,StaleReason', './internal/p2p'], {
    cwd: join(copy, 'netd'),
    env: {...process.env, GOCACHE: gocache},
    encoding: 'utf8',
  });
  assert.equal(listed.status, 0, listed.stderr);
  const info = JSON.parse(listed.stdout) as {ImportPath: string; Stale?: boolean; StaleReason?: string};
  assert.equal(info.ImportPath, 'example.test/netd/internal/p2p');
  assert.notEqual(info.Stale, true, info.StaleReason);
  const report = await mutate(root, base, {prCount: 12, fileCount: 12, prMs: 60000, fileMs: 45000});
  assert.equal(report.ok, true, report.violations.join('\n'));
  assert.equal(report.evidence, 'exercised');
  assert.ok(report.results.some(row => row.file === service && row.status === 'killed'));
  assert.ok(report.results.some(row => row.file === bridge && row.status === 'killed'));
});
