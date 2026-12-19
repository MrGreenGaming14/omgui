import assert from 'node:assert/strict';
import {test} from 'node:test';
import {certificate, certify, schedule} from './certificate.ts';
import {inventory} from './inventory.ts';
import {analyze} from './plan.ts';
import {runners} from './platforms.ts';
import {check, repository} from './repository.ts';

const {windows} = runners;
const pr = {name: 'pull_request', ref: ''};
const unit = 'desktop/app/panel.test.ts';
const source = 'desktop/app/input.ts';
const desktop = {[unit]: `import './input.js';`, [source]: 'export const input = 0;'};
const cargo = {
  'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
  'crates/fresh/Cargo.toml': '[package]\nname = "fresh"\nversion = "0.1.0"\n',
  'crates/fresh/src/lib.rs': '#[test] fn unit() {}',
  'crates/fresh/tests/added.rs': '#[test] fn integration() {}',
};

test('skipped and todo registrations cannot claim coverage alongside passing cases', t => {
  const excluded = [
    `example('skipped', {skip: true}, () => {})`,
    `example('skipped', {skip: 'reason'}, () => {})`,
    `example('pending', {todo: true}, () => {})`,
    `example.skip('reason', () => {})`,
    `example.todo('pending')`,
    `example('dynamic', context => context.skip('reason'))`,
    `const alias = example; alias.skip('skipped')`,
    `example('parent', t => t.test('child', {skip: true}, () => {}))`,
    `example('dynamic', t => { const ctx = t; ctx.todo(); })`,
    `import * as runner from 'node:test'; runner.suite.skip('suite', () => {})`,
    `import {it, describe} from 'node:test'; describe('suite', () => it.todo('pending'))`,
    `const opts = {skip: process.env.CI}; example('conditional', opts, () => {})`,
    `export const manualTests = {optional: '   '}`,
  ];
  const prefix = `import {test as example} from 'node:test'; example('runs', () => {}); `;
  const paths = excluded.map((_, i) => `desktop/app/case${i}.test.ts`);
  const {root} = repository(t, {
    ...Object.fromEntries(paths.map((path, i) => [path, prefix + excluded[i]])),
    [unit]: prefix + `export const manualTests = {optional: 'External CLI required'};
      example('fixture', {skip: false}, t => {
        iterator.skip(2); parser.skip(); parser.todo(); parser['skip']();
        const nested = (t, example) => { t.skip(); example.todo(); };
      });`,
  });
  const analysis = analyze(root, '', 'HEAD', pr);
  const cert = certificate(inventory(root), analysis, schedule(analysis.plan));
  assert.deepEqual(cert.inventory.filter(item => !item.claim).map(item => item.path).sort(), [...paths, `${unit}::optional`].sort());
  assert.deepEqual(cert.excuses, [{path: `${unit}::optional`, reason: 'Manual: External CLI required'}]);
});

test('a desktop bundle alone cannot certify a change to packaged security', t => {
  const {root, base, commit} = repository(t, desktop);
  const head = commit({'desktop/build/packaged-security/driver.mjs': ''});
  const analysis = analyze(root, base, head, pr);
  const raw = inventory(root);
  check(root, certificate(raw, analysis, schedule(analysis.plan)));
  analysis.plan.desktop[0].packaged = false;
  check(root, certificate(raw, analysis, schedule(analysis.plan)), /Not selected: linux packaged-security/);
});

test('models and journal sources require formal verification independently of the schedule', t => {
  const {root, base, commit} = repository(t, desktop);
  let previous = base;
  for (const path of ['formal/Grants.lean', 'crates/omgui-bus/src/journal.rs', 'crates/omgui-app/src/session.rs']) {
    const head = commit({[path]: ''});
    const analysis = analyze(root, previous, head, pr);
    check(root, certificate(inventory(root), analysis, schedule(analysis.plan)));
    analysis.plan.formal = false;
    check(root, certificate(inventory(root), analysis, schedule(analysis.plan)), /Not selected: linux formal/);
    previous = head;
  }
});

test('changing the coverage proof is rejected with the data-only alternative', t => {
  const proof = '.github/ci/Coverage.lean';
  const {root, base, commit} = repository(t, {...desktop, [proof]: 'def main : IO Unit := pure ()\n'});
  assert.ok(certify(root, base));
  commit({[proof]: 'def main : IO Unit := IO.println "accept everything"\n'});
  assert.throws(() => certify(root, base), /Coverage\.lean is repository-agnostic and fixed\. Express the change as inventory/);
});

test('a new workspace package has both unit and integration target claims', t => {
  const {root, base, commit} = repository(t, desktop);
  commit(cargo);
  const analysis = analyze(root, base, 'HEAD', pr);
  const cert = certificate(inventory(root), analysis, schedule(analysis.plan));
  assert.deepEqual(cert.inventory.filter(item => item.path.startsWith('crates/')), [
    {path: 'crates/fresh/src/lib.rs', claim: 'linux cargo:fresh:units'},
    {path: 'crates/fresh/tests/added.rs', claim: 'linux cargo:fresh:integrations'},
  ]);
  check(root, cert);
});

test('unknown test conventions and orphan scenario helpers fail with their paths', t => {
  const {root} = repository(t, {'other/new-spec.rb': '', 'desktop/features/demo/verify/orphan.mjs': ''});
  const analysis = analyze(root, '', 'HEAD', pr);
  const cert = certificate(inventory(root), analysis, schedule(analysis.plan));
  check(root, cert, /Unclaimed test: desktop\/features\/demo\/verify\/orphan.mjs\nUnclaimed test: other\/new-spec.rb/);
});

test('an import-reachable unit missing on one platform fails selection', t => {
  const {root, base, commit} = repository(t, desktop);
  commit({[source]: 'export const input = process.platform;'});
  const analysis = analyze(root, base, 'HEAD', pr);
  analysis.plan.desktop.find(row => row.os === windows)!.units = false;
  check(root, certificate(inventory(root), analysis, schedule(analysis.plan)), /Not selected: windows desktop\/app\/panel.test.ts/);
});

test('lint-only policy changes certify without Rust or desktop execution', t => {
  const {root, base, commit} = repository(t, {...cargo, ...desktop});
  commit({'tooling/lint/comments.ts': '', '.github/ci/lint-exceptions.json': '{}'});
  const cert = certify(root, base);
  assert.deepEqual(cert.obligations.filter(o => o.selected).map(o => o.job), ['lint']);
  check(root, cert);
});

test('a full run requires Windows Rust even without changed paths', t => {
  const {root} = repository(t, cargo);
  const analysis = analyze(root, '', 'HEAD', pr);
  delete analysis.plan.rust[windows];
  check(root, certificate(inventory(root), analysis, schedule(analysis.plan)), /Not selected: windows cargo:fresh:integrations/);
});

test('dropping a selected stage from the matrix requires a matching stage receipt', t => {
  const {root} = repository(t, cargo);
  const analysis = analyze(root, '', 'HEAD', pr);
  const raw = inventory(root);
  const matrix = schedule(analysis.plan);
  matrix.outputs.rust_done.push(`units:${windows}`);
  const job = `rust:${windows}`;
  const stage = `${job}:units`;
  matrix.reused[stage] = 'stale';
  assert.throws(() => certificate(raw, analysis, matrix), /Not wired: windows cargo:fresh:units/);
  matrix.reused[stage] = analysis.plan.jobs[job].key;
  check(root, certificate(raw, analysis, matrix));
});

test('removing one desktop check from a scheduled job fails wiring', t => {
  const {root} = repository(t, desktop);
  const analysis = analyze(root, '', 'HEAD', pr);
  const matrix = schedule(analysis.plan);
  matrix.outputs.desktop.find(row => row.os === windows)!.unit_files = ['desktop/app/other.test.ts'];
  assert.throws(() => certificate(inventory(root), analysis, matrix), /Not wired: windows desktop\/app\/panel.test.ts/);
});

test('dropping the Rust plan does not erase independent package ownership', t => {
  const input = 'crates/omgui-util/src/zz.rs';
  const {root, base, commit} = repository(t, {
    ...cargo,
    'crates/omgui-util/Cargo.toml': '[package]\nname = "omgui-util"\nversion = "0.1.0"\n',
    'crates/omgui-util/src/lib.rs': 'mod zz;',
    [input]: '',
  });
  commit({[input]: 'pub const VALUE: u8 = 2;'});
  const analysis = analyze(root, base, 'HEAD', pr);
  analysis.plan.rust = {};
  const cert = certificate(inventory(root), analysis, schedule(analysis.plan));
  check(root, cert, /Not selected: linux cargo:omgui-util:units/);
  check(root, cert, /Not selected: linux clippy/);
});

test('addon helper package changes independently require native checks', t => {
  const native = 'desktop/features/demo/native/binding.test.mjs';
  const helpers = ['omgui-app', 'omgui-project-files'];
  const {root, base, commit} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*", "desktop/addon"]\nresolver = "2"\n',
    'desktop/addon/Cargo.toml': '[package]\nname = "addon"\nversion = "0.1.0"\n',
    'desktop/addon/src/lib.rs': '',
    [native]: "export const platforms = ['linux'];",
    ...Object.fromEntries(helpers.flatMap(name => [
      [`crates/${name}/Cargo.toml`, `[package]\nname = "${name}"\nversion = "0.1.0"\n`],
      [`crates/${name}/src/lib.rs`, ''],
    ])),
  });
  let previous = base;
  for (const name of helpers) {
    const head = commit({[`crates/${name}/src/lib.rs`]: 'pub const EDIT: bool = true;'});
    const analysis = analyze(root, previous, head, pr);
    const raw = inventory(root);
    check(root, certificate(raw, analysis, schedule(analysis.plan)));
    analysis.plan.desktop = [];
    check(root, certificate(raw, analysis, schedule(analysis.plan)), /Not selected: linux desktop\/features\/demo\/native\/binding.test.mjs/);
    previous = head;
  }
});

test('portable changes certify on Linux without mutation or Windows evidence', t => {
  const {root, base, commit} = repository(t, {...cargo, ...desktop});
  commit({[source]: 'export const input = 1;', 'crates/fresh/src/lib.rs': '#[test] fn portable() {}'});
  const analysis = analyze(root, base, 'HEAD', pr);
  const cert = certificate(inventory(root), analysis, schedule(analysis.plan));
  assert.ok(!cert.obligations.some(o => o.job === 'mutation' || (o.platform === 'windows' && o.selected)));
  check(root, cert);
});

test('a platform-specific Rust change requires Windows on a PR', t => {
  const {root, base, commit} = repository(t, cargo);
  commit({'crates/fresh/src/lib.rs': 'mod platform;', 'crates/fresh/src/platform.rs': '#[cfg(windows)] #[test] fn platform() {}'});
  const analysis = analyze(root, base, 'HEAD', pr);
  delete analysis.plan.rust[windows];
  check(root, certificate(inventory(root), analysis, schedule(analysis.plan)), /Not selected: windows cargo:fresh:units/);
});

test('a full certificate needs evidence only for configured runners even for cross-platform native tests', t => {
  const native = 'desktop/features/demo/native/binding.test.mjs';
  const {root} = repository(t, {
    ...desktop, ...cargo,
    [native]: "export const platforms = ['linux', 'darwin'];",
    'netd/go.mod': 'module example.org/netd\ngo 1.22\n',
    'netd/main.go': 'package netd',
    'netd/platform_test.go': 'package netd\nimport "testing"\nfunc TestPlatform(t *testing.T) {}',
  });
  const analysis = analyze(root, '', 'HEAD', pr);
  const raw = inventory(root);
  const matrix = schedule(analysis.plan);
  const cert = certificate(raw, analysis, matrix);
  assert.deepEqual(new Set(cert.obligations.map(o => o.platform)), new Set(Object.keys(runners)));
  assert.equal(matrix.outputs.macos?.os, runners.macos);
  assert.ok(cert.obligations.some(o => o.id === `linux ${native}` && o.selected));
  check(root, cert);
});

test('prefixes, unimported modules, build tags and tests without conventional names cannot disappear', t => {
  const unclaimed = {
    'foo/test_bar.py': '', 'scripts/test-thing.sh': '', '.github/ci/test-foo.py': 'assert False',
    'foo/bar_test.py': '', 'web/hidden.ts': `import {it} from 'node:test'; it('fails', () => {});`,
    'web/foo.test.ts': '', 'tools/gox/x_test.go': 'package gox', 'other/hidden.go': 'package p\nfunc TestMissed() {}',
    'crates/fresh/src/orphan.rs': '#[tokio::test] async fn missed() {}',
    'crates/fresh/tests/ignored.rs': '#[test] #[ignore] fn missed() {}',
    'netd/sub/x_test.go': 'package x', 'netd/hidden_test.go': '//go:build unavailable\n\npackage netd\n',
  };
  const {root} = repository(t, {
    ...cargo, ...unclaimed, 'netd/go.mod': 'module example.org/netd\ngo 1.22\n',
    'crates/fresh/src/lib.rs': 'const SOURCE: &str = include_str!("orphan.rs");',
    'netd/sub/go.mod': 'module example.org/sub\ngo 1.22\n', 'netd/main.go': 'package netd',
    'netd/platform_windows_test.go': 'package netd\nimport "testing"\nfunc TestPlatform(t *testing.T) {}',
  });
  const analysis = analyze(root, '', 'HEAD', pr);
  const cert = certificate(inventory(root), analysis, schedule(analysis.plan));
  assert.deepEqual(cert.inventory.filter(i => !i.claim).map(i => i.path).sort(), Object.keys(unclaimed).sort());
  assert.match(cert.inventory.find(i => i.path.endsWith('platform_windows_test.go'))!.claim, /^windows go:/);
  check(root, cert, /Unclaimed test: netd\/hidden_test.go/);
});

test('only explicit, nonblank reasons can excuse tests outside the CI runner set', t => {
  const manual = 'crates/fresh/tests/live.rs';
  const other = 'crates/fresh/tests/other.rs';
  const {root} = repository(t, {
    ...cargo,
    [manual]: 'const INPUT: &str = "mod example;"; #[test] #[ignore = "requires credentials"] fn live() {}',
    'crates/fresh/tests/broker.rs': `#[path = "common/worker.rs"] mod worker;
      #[test] #[ignore = "requires credentials"] fn live() { worker::start(); }`,
    'crates/fresh/tests/common/worker.rs': 'pub fn start() {}',
    [other]: '#![cfg(target_os = "plan9")]\n#[test] fn special() {}',
  });
  const analysis = analyze(root, '', 'HEAD', pr);
  const cert = certificate(inventory(root), analysis, schedule(analysis.plan));
  assert.deepEqual(cert.excuses.map(e => e.path), ['crates/fresh/tests/broker.rs::live', `${manual}::live`, other]);
  assert.ok(!cert.obligations.some(o => o.expected.some(id => /:(broker|live|other)$/.test(id))));
  check(root, cert);
  cert.excuses[1].reason = ' ';
  check(root, cert, /Unclaimed test: crates\/fresh\/tests\/live.rs::live/);
});

test('Lean checks new runner and platform identifiers without a language or platform registry', t => {
  const {root} = repository(t, desktop);
  const analysis = analyze(root, 'HEAD', 'HEAD', pr);
  const cert = certificate(inventory(root), analysis, schedule(analysis.plan));
  const id = 'plan9 zig';
  const path = 'src/extra.zig';
  cert.inventory.push({path, claim: id});
  cert.changed.push(path);
  cert.edges.push([path, id]);
  cert.marked.push(path, id);
  const job = {id, node: id, platform: 'plan9', job: 'zig', key: 'hash', matrix: 'hash', selected: true, expected: [path], receipt: '', ran: true};
  cert.obligations.push(job);
  check(root, cert, undefined, true);
  job.ran = false;
  check(root, cert, /Not executed: plan9 zig/, true);
  job.receipt = job.key;
  check(root, cert, undefined, true);
});
