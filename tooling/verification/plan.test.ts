import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {writeFileSync} from 'node:fs';
import {join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {plan} from './plan.ts';
import {platforms, runners} from './platforms.ts';
import {repository} from './repository.ts';

const {linux} = runners;
const pr = {name: 'pull_request', ref: 'refs/pull/1/merge'};
const app = 'desktop/features/sample';
const linuxNative = `${app}/native/restricted.test.mjs`;
const otherNative = `${app}/native/shared.test.mjs`;
const nativeInput = `${app}/native/helper.mjs`;
const runtime = `${app}/verify/linked.runtime.mjs`;
const canary = `${app}/verify/canary.runtime.mjs`;
const product = `${app}/renderer/screen.ts`;
const unit = `${app}/renderer/screen.test.ts`;

const workspace = (addon = false) => `[workspace]\nresolver = "2"\nmembers = ["crates/*"${addon ? ', "desktop/addon"' : ''}]\n`;
const manifest = (name: string) => `[package]\nname = "${name}"\nversion = "0.1.0"\nedition = "2021"\n`;

function pkg(name: string, cargo = '', source = '') {
  return {[`crates/${name}/Cargo.toml`]: manifest(name) + cargo, [`crates/${name}/src/lib.rs`]: source};
}

function scenarios(platform: string) {
  return platform === 'linux' ? [canary, runtime] : platform === 'windows' ? [runtime] : [];
}

function desktop() {
  return {
    [linuxNative]: "import './helper.mjs'; export const platforms = ['linux'];",
    [otherNative]: '',
    [nativeInput]: 'export const setting = 1;',
    [runtime]: "import '../renderer/screen.ts'; export const platforms = ['linux', 'win32']; export async function run() {}",
    [canary]: 'export const addonCanary = true; export async function run() {}',
    [product]: 'export const screen = 1;',
    [unit]: "import './screen.js';",
    [`${app}/renderer/unrelated.test.ts`]: '',
  };
}

test('release staging follows the security probes and host, and reuse includes packaged helpers', t => {
  const {root, base, commit} = repository(t, desktop());
  let previous = base;
  for (const path of [
    'desktop/build/packaged-security.mjs', 'desktop/build/packaged-security/probe-preload.cjs',
    'desktop/app/host/main.ts', '.github/ci/stage-release.sh', '.github/workflows/release.yml',
  ]) {
    const head = commit({[path]: ''});
    const result = plan(root, previous, head, pr);
    assert.deepEqual(result.desktop.filter(row => row.packaged).map(row => row.platform),
      result.full ? ['linux', 'windows'] : ['linux']);
    previous = head;
  }
  const host = commit({'desktop/app/host/main.ts': "import '../composition/ipc.js';"});
  const ipc = commit({'desktop/app/composition/ipc.ts': 'export const channel = 1;'});
  assert.equal(plan(root, host, ipc, pr).desktop[0].packaged, true);
  previous = ipc;
  const driver = commit({'desktop/build/packaged-security/driver.mjs': 'process.platform;'});
  const staged = plan(root, previous, driver, pr);
  assert.deepEqual(staged.desktop.filter(row => row.packaged).map(row => row.platform), ['linux', 'windows']);
  const helper = commit({'netd/main.go': 'package main'});
  assert.notEqual(plan(root, previous, helper, pr).jobs['desktop:linux'].key, staged.jobs['desktop:linux'].key);
  assert.ok(plan(root, helper, commit({[product]: 'export const screen = 2;'}), pr).desktop.every(row => !row.packaged));
});

test('formal receipts depend on models and their grant and journal implementations', t => {
  const {root, base, commit} = repository(t, {
    'Cargo.toml': workspace(), ...pkg('omgui-trust'), ...pkg('omgui-p2p'), ...pkg('omgui-bus'), ...pkg('omgui-app'),
  });
  let previous = base;
  const keys = new Set<string>();
  for (const path of [
    'formal/Grants.cfg', 'crates/omgui-trust/src/store.rs', 'crates/omgui-p2p/src/node.rs',
    'formal/Journal.tla', 'crates/omgui-bus/src/journal.rs', 'crates/omgui-app/src/session.rs',
  ]) {
    const head = commit({[path]: ''});
    const result = plan(root, previous, head, pr);
    assert.ok(result.formal && result.jobs.formal.key);
    assert.ok(!keys.has(result.jobs.formal.key));
    keys.add(result.jobs.formal.key);
    previous = head;
  }
  assert.equal(plan(root, previous, commit({'crates/omgui-p2p/src/other.rs': ''}), pr).formal, false);
});

test('merge groups plan the checked-out group head against its event base, not a PR ancestor', t => {
  const {root, base, commit} = repository(t, desktop());
  const first = commit({[product]: 'export const screen = 2;'});
  const head = commit({'netd/main.go': 'package main'});
  const eventPath = join(root, 'event.json');
  const script = fileURLToPath(new URL('../../.github/ci/ci_reuse.py', import.meta.url));
  function history(sha: string) {
    writeFileSync(eventPath, JSON.stringify({merge_group: {base_sha: base, head_sha: sha}}));
    return execFileSync('python3', [script, 'history'], {cwd: root, encoding: 'utf8', stdio: 'pipe',
      env: {...process.env, RUNNER_TEMP: root, GITHUB_EVENT_PATH: eventPath, GITHUB_EVENT_NAME: 'merge_group'}});
  }
  const from = history(head).trim().slice('base='.length);
  const group = plan(root, from, 'HEAD', {name: 'merge_group', ref: 'refs/heads/gh-readonly-queue/main/pr-2'});
  assert.equal(from, base);
  assert.equal(group.full, false);
  assert.ok(group.desktop.some(row => row.typecheck));
  assert.deepEqual(group.go, Object.values(runners));
  assert.deepEqual(plan(root, base, head, pr).go, [linux]);
  assert.throws(() => history(first), /Checkout does not match merge group head/);
});

test('expands Rust packages transitively across normal, build and dev dependencies', t => {
  const {root, base, commit} = repository(t, {
    'Cargo.toml': workspace(),
    ...pkg('leaf'),
    ...pkg('dev', '[dev-dependencies]\nleaf = { path = "../leaf" }\n'),
    ...pkg('build', '[build-dependencies]\ndev = { path = "../dev" }\n'),
    'crates/build/build.rs': 'fn main() {}',
    ...pkg('top', '[dependencies]\nbuild = { path = "../build" }\n'),
    ...pkg('unrelated'),
  });
  const head = commit({'crates/leaf/src/lib.rs': 'pub const EDIT: bool = true;'});
  const {rust} = plan(root, base, head, pr);
  assert.deepEqual(rust[linux], {packages: ['build', 'dev', 'leaf', 'top'], stub: false, netd: false, omp: false});
  assert.deepEqual(Object.keys(rust), [linux]);
});

test('Windows follows platform-specific code in either revision, not its crate or directory', t => {
  const file = 'crates/leaf/src/lib.rs';
  const {root, base, commit} = repository(t, {'Cargo.toml': workspace(), ...pkg('leaf'), ...desktop()});
  const ui = commit({[product]: 'export const screen = 2;'});
  const portable = plan(root, base, ui, pr);
  assert.deepEqual(portable.desktop.map(row => row.os), [linux]);
  const queued = plan(root, base, ui, {name: 'merge_group', ref: 'refs/heads/gh-readonly-queue/main/pr-1'});
  assert.deepEqual(queued.desktop.map(row => row.os), Object.values(runners));
  assert.deepEqual(queued.go, []);
  assert.deepEqual(queued.rust, {});
  assert.ok(!('mutation' in portable.jobs));
  const portableRust = commit({[file]: '#[cfg(test)] mod tests { #[cfg(windows)] fn run() {} }'});
  assert.deepEqual(Object.keys(plan(root, ui, portableRust, pr).rust), [linux]);
  let plain = portableRust;
  for (const name of ['platform.rs', 'platform/mod.rs', 'platform/linux.rs', 'io/exec_windows.rs', 'fd_unix.rs', 'ui_macos.rs', 'fs_linux.rs']) {
    const path = `crates/leaf/src/${name}`;
    const specific = commit({[path]: 'fn run() {}'});
    const removed = commit({[path]: null});
    for (const [from, to] of [[plain, specific], [specific, removed]]) {
      assert.deepEqual(Object.keys(plan(root, from, to, pr).rust), Object.values(runners), name);
    }
    plain = removed;
  }
  const addon = commit({'desktop/addon/build.mjs': 'export const platform = process.platform;'});
  assert.deepEqual(plan(root, plain, addon, pr).desktop.map(row => row.os), Object.values(runners));
  const target = commit({'crates/leaf/Cargo.toml': manifest('leaf') + `[target.'cfg(unix)'.dependencies]\n`});
  assert.deepEqual(Object.keys(plan(root, addon, target, pr).rust), Object.values(runners));
  const tagged = commit({'netd/main.go': '//go:build windows\npackage main'});
  const named = commit({'netd/main_unix.go': 'package main'});
  assert.deepEqual(plan(root, target, tagged, pr).go, Object.values(runners));
  assert.deepEqual(plan(root, tagged, named, pr).go, Object.values(runners));
  const pin = commit({'netd/go.mod': 'module example.org/netd\ngo 1.22\n'});
  assert.deepEqual(plan(root, named, pin, pr).go, Object.values(runners));
});

test('inferred Rust fixture paths and runtime binaries affect packages beyond their owners', t => {
  const literal = 'data/nested/input.json';
  const included = 'data/outside.bin';
  const {root, base, commit} = repository(t, {
    'Cargo.toml': workspace(),
    ...pkg('reader', '', 'mod fixture_tests;'),
    'crates/reader/src/fixture_tests.rs': `const FIXTURE: &str = "${literal}";`,
    ...pkg('worker'),
    'crates/worker/src/bin/late-worker.rs': 'fn main() {}',
    ...pkg('runner'),
    'crates/runner/tests/end_to_end.rs': `const DATA: &[u8] = include_bytes!("../../../${included}");
      fn helper() { std::process::Command::new("late-worker"); }
      fn env() { for var in ["OMGUI_NETD", "OMGUI_SANDBOX_STUB", "OMGUI_TEST_OMP"] { std::env::var(var).ok(); } }`,
    [literal]: '{}',
    [included]: 'first',
  });
  const literalEdit = commit({[literal]: null});
  assert.deepEqual(plan(root, base, literalEdit, pr).rust[linux].packages, ['reader']);
  const includedEdit = commit({[included]: 'second'});
  assert.deepEqual(plan(root, literalEdit, includedEdit, pr).rust[linux].packages, ['runner']);
  const binaryEdit = commit({'crates/worker/src/bin/late-worker.rs': 'fn main() { println!("changed"); }'});
  assert.deepEqual(plan(root, includedEdit, binaryEdit, pr).rust[linux], {
    packages: ['runner', 'worker'], stub: true, netd: true, omp: true,
  });
});

test('Rust fixture suffix matching requires a directory unless a bare name resolves locally', t => {
  const host = 'desktop/app/host/main.ts';
  const fixture = 'data/nested/name.json';
  const local = 'local.json';
  const {root, base, commit} = repository(t, {
    'Cargo.toml': workspace(true),
    ...pkg('leaf'),
    'desktop/addon/Cargo.toml': manifest('addon'),
    'desktop/addon/src/lib.rs': 'const PATHS: &[&str] = &["main.ts", "nested/name.json", "local.json"];',
    [host]: '',
    [fixture]: '{}',
    [local]: '{}',
    ...desktop(),
  });
  const hostEdit = commit({[host]: 'export const host = 1;'});
  const result = plan(root, base, hostEdit, pr);
  assert.deepEqual(result.rust, {});
  assert.deepEqual(result.desktop.map(row => [row.platform, row.native]), [['linux', 'none']]);
  const fixtureEdit = commit({[fixture]: '{"edited": true}'});
  assert.deepEqual(plan(root, hostEdit, fixtureEdit, pr).rust[linux].packages, ['addon']);
  const localEdit = commit({[local]: '{"edited": true}'});
  assert.deepEqual(plan(root, fixtureEdit, localEdit, pr).rust[linux].packages, ['addon']);
});

test('portable Rust build inputs select the Linux workspace', t => {
  const {root, base, commit} = repository(t, {
    'Cargo.toml': workspace(),
    ...pkg('leaf'),
    ...pkg('unrelated'),
  });
  let before = base;
  for (const [file, source] of [
    ['Cargo.toml', manifest('leaf') + '\n[features]\nextra = []\n'],
    ['build.rs', 'fn main() {}'],
  ]) {
    const head = commit({[`crates/leaf/${file}`]: source});
    const result = plan(root, before, head, pr);
    assert.equal(result.full, false);
    assert.deepEqual(Object.keys(result.rust), [linux]);
    assert.equal(result.rust[linux].packages, 'all');
    before = head;
  }
});

test('Rust traversal literals do not turn a single native test edit into an addon rebuild', t => {
  const {root, base, commit} = repository(t, {
    'Cargo.toml': workspace(true),
    ...pkg('reader', '', 'const PARENT: &str = "..";'),
    'desktop/addon/Cargo.toml': manifest('addon'),
    'desktop/addon/src/lib.rs': 'const PATHS: &[&str] = &[".", "..", "../..", "src/../..", "../addon"];',
    ...desktop(),
  });
  const head = commit({[linuxNative]: "export const platforms = ['linux']; export const caseId = 1;"});
  const result = plan(root, base, head, pr);
  assert.deepEqual(result.rust, {});
  assert.deepEqual(result.desktop.map(row => [row.platform, row.native, row.runtime_files]), [
    ['linux', linuxNative.slice('desktop/'.length), []],
  ]);
});

test('product edits reach feature scenarios without imports and shared host edits reach every feature', t => {
  const other = 'desktop/features/other/verify/start.lifecycle.mjs';
  const {root, base, commit} = repository(t, {
    ...desktop(),
    [runtime]: "export const platforms = ['linux', 'win32']; export async function run() {}",
    [other]: "export const platforms = ['win32']; export async function run() {}",
  });
  const feature = commit({[product]: 'export const screen = 2;'});
  assert.deepEqual(plan(root, base, feature, pr).desktop.map(row => [row.platform, row.runtime_files]),
    [['linux', scenarios('linux')]]);
  const shared = commit({'desktop/app/host/main.ts': 'export const host = process.platform;'});
  assert.deepEqual(plan(root, feature, shared, pr).desktop.map(row => [row.platform, row.runtime_files]),
    platforms.filter(({platform}) => scenarios(platform).length).map(({platform}) =>
      [platform, platform === 'windows' ? [other, runtime] : scenarios(platform)]));
});

test('desktop planning separates a native file edit, native dependencies, runtime reach and addon canaries', t => {
  const {root, base, commit} = repository(t, {
    'Cargo.toml': workspace(true),
    ...pkg('native_dep', '', 'pub mod platform;'),
    'crates/native_dep/src/platform.rs': '',
    'desktop/addon/Cargo.toml': manifest('addon') + '[dependencies]\nnative_dep = { path = "../../crates/native_dep" }\n',
    'desktop/addon/src/lib.rs': '',
    ...desktop(),
  });
  const single = commit({[linuxNative]: "import './helper.mjs'; export const platforms = ['linux']; export const caseId = 1;"});
  assert.deepEqual(plan(root, base, single, pr).desktop.map(row => [row.platform, row.native, row.smoke]), [
    ['linux', linuxNative.slice('desktop/'.length), false],
  ]);
  const shared = commit({[linuxNative]: "import './helper.mjs'; export const platforms = ['linux']; export const caseId = 2;", [otherNative]: 'export const caseId = 2;'});
  assert.deepEqual(plan(root, single, shared, pr).desktop.map(row => row.native), ['full']);
  const imported = commit({[nativeInput]: 'export const setting = 2;'});
  assert.deepEqual(plan(root, shared, imported, pr).desktop.map(row => row.native), ['full']);
  const ui = commit({[product]: 'export const screen = 2;'});
  assert.deepEqual(plan(root, imported, ui, pr).desktop.map(row => [row.platform, row.typecheck, row.unit_files, row.bundle, row.runtime_files]),
    [['linux', true, [unit], true, scenarios('linux')]]);
  const addon = commit({'crates/native_dep/src/platform.rs': 'pub const EDIT: bool = cfg!(unix);'});
  assert.deepEqual(plan(root, ui, addon, pr).desktop.map(row => [row.platform, row.native, row.runtime_files]),
    platforms.map(({platform}) => [platform, 'full', platform === 'linux' ? [canary] : []]));
  const importer = commit({[otherNative]: `import './${linuxNative.split('/').pop()}';`});
  const importedTest = commit({[linuxNative]: "import './helper.mjs'; export const platforms = ['linux']; export const caseId = 3;"});
  assert.deepEqual(plan(root, importer, importedTest, pr).desktop.map(row => row.native), ['full']);
});

test('full runs schedule every desktop check for its declared platform and the Rust workspace on every runner', t => {
  const {root, base, commit} = repository(t, {'Cargo.toml': workspace(), ...pkg('leaf'), ...desktop()});
  const workflow = commit({'.github/workflows/ci.yml': 'name: Fixture'});
  const tooling = commit({'tooling/driver/run.mjs': ''});
  const rootManifest = commit({'Cargo.toml': workspace() + '\n[workspace.package]\nedition = "2021"\n'});
  for (const [from, to, event] of [
    ['', base, pr], ['0'.repeat(40), base, pr], ['unreadable', base, pr], [base, workflow, pr],
    [workflow, tooling, pr], [tooling, rootManifest, pr],
    [base, base, {name: 'push', ref: 'refs/heads/main'}], [base, base, {name: 'workflow_dispatch', ref: ''}],
    [base, base, {name: 'schedule', ref: 'refs/heads/main'}],
    [base, base, {name: 'release', ref: 'refs/tags/v1'}], [base, base, {name: 'push', ref: 'refs/tags/v1'}],
  ] as const) {
    const result = plan(root, from, to, event);
    assert.equal(result.full, true);
    assert.equal(result.lint, true);
    assert.equal(result.theme, true);
    assert.equal(result.formal, true);
    assert.deepEqual(result.go, Object.values(runners));
    assert.deepEqual(Object.keys(result.rust), Object.values(runners));
    for (const {os} of platforms) assert.equal(result.rust[os].packages, 'all');
    assert.deepEqual(result.desktop.map(row => [row.platform, row.typecheck, row.units, row.unit_files, row.bundle, row.native, row.runtime_files]),
      platforms.map(({platform}) => [platform, true, true, [], true, 'full', scenarios(platform)]));
  }
});

test('lint policy and checks affect only lint while shared verification code invalidates every job', t => {
  const {root, base, commit} = repository(t, {'Cargo.toml': workspace(), ...pkg('leaf'), ...desktop()});
  const global = commit({'tooling/verification/plan.ts': 'export const version = 1;'});
  let prior = plan(root, base, global, pr);
  let previous = global;
  for (const file of ['tooling/lint/comments.ts', '.github/ci/lint-fixtures.json', '.github/ci/lint-exceptions.json']) {
    const head = commit({[file]: ''});
    assert.deepEqual(Object.keys(plan(root, previous, head, pr).jobs), ['lint']);
    const next = plan(root, base, head, pr);
    assert.notEqual(next.jobs.lint.key, prior.jobs.lint.key);
    for (const job of [`rust:${linux}`, `go:${linux}`, 'desktop:linux']) assert.equal(next.jobs[job].key, prior.jobs[job].key);
    prior = next;
    previous = head;
  }
  for (const file of ['tooling/verification/plan.ts', 'tooling/lint/imports.ts', '.github/ci/ci_reuse.py']) {
    const next = plan(root, base, commit({[file]: 'changed'}), pr);
    for (const job of [`rust:${linux}`, `go:${linux}`, 'desktop:linux']) assert.notEqual(next.jobs[job].key, prior.jobs[job].key);
    prior = next;
  }
});

test('job keys cover their plan and reachable inputs but do not depend on unrelated changes or the working tree', t => {
  const {root, base, commit} = repository(t, {
    'Cargo.toml': workspace(),
    ...pkg('leaf', '', 'pub const FIXTURE: &[u8] = include_bytes!("../../../data/rust.bin");'),
    'data/rust.bin': 'one',
    'netd/main.go': 'package main',
    ...desktop(),
  });
  const changedPaths = commit({[product]: 'export const screen = 2;', 'data/rust.bin': 'two', 'netd/main.go': 'package main\n'});
  const initial = plan(root, base, changedPaths, pr);
  const unrelated = commit({'README.md': '# Unrelated'});
  const afterReadme = plan(root, base, unrelated, pr);
  assert.notEqual(initial.jobs.lint.key, afterReadme.jobs.lint.key);
  assert.equal(initial.jobs[`rust:${linux}`].key, afterReadme.jobs[`rust:${linux}`].key);
  assert.equal(initial.jobs[`go:${linux}`].key, afterReadme.jobs[`go:${linux}`].key);
  assert.equal(initial.jobs['desktop:linux'].key, afterReadme.jobs['desktop:linux'].key);
  writeFileSync(join(root, runtime), 'invalid working tree edit');
  assert.deepEqual(plan(root, base, changedPaths, pr), initial);
  writeFileSync(join(root, runtime), desktop()[runtime]);
  const changedRust = commit({'data/rust.bin': 'three'});
  const afterRust = plan(root, base, changedRust, pr);
  assert.deepEqual(afterRust.rust, afterReadme.rust);
  assert.notEqual(afterRust.jobs[`rust:${linux}`].key, afterReadme.jobs[`rust:${linux}`].key);
  assert.equal(afterRust.jobs['desktop:linux'].key, afterReadme.jobs['desktop:linux'].key);
  assert.equal(afterRust.jobs[`go:${linux}`].key, afterReadme.jobs[`go:${linux}`].key);
  const changedDesktop = commit({[product]: 'export const screen = 3;'});
  const afterDesktop = plan(root, base, changedDesktop, pr);
  assert.deepEqual(afterDesktop.desktop, afterRust.desktop);
  assert.notEqual(afterDesktop.jobs['desktop:linux'].key, afterRust.jobs['desktop:linux'].key);
  assert.equal(afterDesktop.jobs[`rust:${linux}`].key, afterRust.jobs[`rust:${linux}`].key);
});
