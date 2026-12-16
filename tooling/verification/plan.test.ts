import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdirSync, mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import {test} from 'node:test';
import type {TestContext} from 'node:test';
import {plan} from './plan.ts';

const linux = 'ubuntu-24.04';
const windows = 'windows-latest';
const pr = {name: 'pull_request', ref: 'refs/pull/1/merge'};
const app = 'desktop/features/sample';
const linuxNative = `${app}/native/restricted.test.mjs`;
const otherNative = `${app}/native/shared.test.mjs`;
const nativeInput = `${app}/native/helper.mjs`;
const runtime = `${app}/verify/linked.runtime.mjs`;
const canary = `${app}/verify/canary.runtime.mjs`;
const product = `${app}/renderer/screen.ts`;
const unit = `${app}/renderer/screen.test.ts`;

function repository(t: TestContext, initial: Record<string, string>) {
  const root = mkdtempSync(join(tmpdir(), 'omgui-plan-test-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  function git(...args: string[]) {
    return execFileSync('git', ['-c', 'user.name=Planner test', '-c', 'user.email=plan@example.test', '-c', 'commit.gpgsign=false', ...args], {
      cwd: root, encoding: 'utf8',
    }).trim();
  }
  git('init', '--quiet', '--initial-branch=main', '--template=');
  function commit(files: Record<string, string | null>) {
    for (const [file, text] of Object.entries(files)) {
      const path = join(root, file);
      if (text === null) rmSync(path);
      else {
        mkdirSync(dirname(path), {recursive: true});
        writeFileSync(path, text);
      }
    }
    git('add', '--all');
    git('commit', '--quiet', '-m', 'Fixture');
    return git('rev-parse', 'HEAD');
  }
  return {root, base: commit(initial), commit};
}

const workspace = (addon = false) => `[workspace]\nresolver = "2"\nmembers = ["crates/*"${addon ? ', "desktop/addon"' : ''}]\n`;
const manifest = (name: string) => `[package]\nname = "${name}"\nversion = "0.1.0"\nedition = "2021"\n`;

function pkg(name: string, cargo = '', source = '') {
  return {[`crates/${name}/Cargo.toml`]: manifest(name) + cargo, [`crates/${name}/src/lib.rs`]: source};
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
  assert.deepEqual(plan(root, base, head, pr).rust, {
    [linux]: {packages: ['build', 'dev', 'leaf', 'top'], stub: false, netd: false, omp: false},
  });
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
  assert.deepEqual(result.desktop.map(row => row.native), ['none', 'none']);
  const fixtureEdit = commit({[fixture]: '{"edited": true}'});
  assert.deepEqual(plan(root, hostEdit, fixtureEdit, pr).rust[linux].packages, ['addon']);
  const localEdit = commit({[local]: '{"edited": true}'});
  assert.deepEqual(plan(root, fixtureEdit, localEdit, pr).rust[linux].packages, ['addon']);
});

test('Windows Rust is triggered by edited platform inputs, not by package membership', t => {
  const condition = 'crates/leaf/src/platform.rs';
  const {root, base, commit} = repository(t, {
    'Cargo.toml': workspace(),
    ...pkg('leaf', '', 'mod platform;'),
    [condition]: '#[cfg(windows)] fn platform() {}',
    ...pkg('dependent', '[dependencies]\nleaf = { path = "../leaf" }\n'),
    ...pkg('unrelated'),
    'Cargo.lock': 'version = 4\n',
  });
  const shared = commit({'crates/leaf/src/lib.rs': 'mod platform; pub const SHARED: bool = true;'});
  assert.deepEqual(plan(root, base, shared, pr).rust[linux].packages, ['dependent', 'leaf']);
  assert.equal(plan(root, base, shared, pr).rust[windows], undefined);
  const removedCfg = commit({[condition]: 'fn platform() {}'});
  const previousCfg = plan(root, shared, removedCfg, pr);
  assert.deepEqual(previousCfg.rust[windows], previousCfg.rust[linux]);
  const newCfg = commit({[condition]: 'fn platform() { let _ = cfg!(unix); }'});
  assert.deepEqual(plan(root, removedCfg, newCfg, pr).rust[windows].packages, ['dependent', 'leaf']);
  const named = commit({'crates/leaf/src/platform_windows.rs': ''});
  assert.deepEqual(plan(root, newCfg, named, pr).rust[windows].packages, ['dependent', 'leaf']);
  const childManifest = commit({'crates/leaf/Cargo.toml': manifest('leaf') + '\n[features]\nextra = []\n'});
  const manifestPlan = plan(root, named, childManifest, pr);
  assert.equal(manifestPlan.full, false);
  assert.equal(manifestPlan.rust[linux].packages, 'all');
  assert.equal(manifestPlan.rust[windows].packages, 'all');
  const lock = commit({'Cargo.lock': 'version = 4\n\n'});
  assert.equal(plan(root, childManifest, lock, pr).rust[windows].packages, 'all');
});

test('Windows Rust detects gated modules by filename or platform API without a local cfg', t => {
  const {root, base, commit} = repository(t, {
    'Cargo.toml': workspace(),
    ...pkg('leaf'),
    ...pkg('consumer', '[dependencies]\nleaf = { path = "../leaf" }\n'),
  });
  let before = base;
  for (const [file, source] of [
    ['windows_tests.rs', '#[test] fn works() {}'],
    ['private_file.rs', 'use std::os::windows::fs::OpenOptionsExt;'],
    ['handles.rs', 'use windows_sys::Win32::Foundation::HANDLE;'],
    ['strings.rs', 'use windows::core::HSTRING;'],
  ]) {
    const head = commit({[`crates/leaf/src/${file}`]: source});
    const {rust} = plan(root, before, head, pr);
    assert.deepEqual(rust[windows].packages, ['consumer', 'leaf']);
    assert.deepEqual(rust[windows], rust[linux]);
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
  assert.deepEqual(plan(root, base, feature, pr).desktop.map(row => [row.platform, row.runtime_files]), [
    ['linux', [canary, runtime]], ['windows', [runtime]],
  ]);
  const shared = commit({'desktop/app/host/main.ts': 'export const host = 1;'});
  assert.deepEqual(plan(root, feature, shared, pr).desktop.map(row => [row.platform, row.runtime_files]), [
    ['linux', [canary, runtime]], ['windows', [other, runtime]],
  ]);
});

test('desktop planning separates a native file edit, native dependencies, runtime reach and addon canaries', t => {
  const {root, base, commit} = repository(t, {
    'Cargo.toml': workspace(true),
    ...pkg('native_dep'),
    'desktop/addon/Cargo.toml': manifest('addon') + '[dependencies]\nnative_dep = { path = "../../crates/native_dep" }\n',
    'desktop/addon/src/lib.rs': '',
    ...desktop(),
  });
  const single = commit({[linuxNative]: "import './helper.mjs'; export const platforms = ['linux']; export const caseId = 1;"});
  assert.deepEqual(plan(root, base, single, pr).desktop.map(row => [row.platform, row.native, row.smoke]), [
    ['linux', linuxNative.slice('desktop/'.length), false],
  ]);
  const shared = commit({[linuxNative]: "import './helper.mjs'; export const platforms = ['linux']; export const caseId = 2;", [otherNative]: 'export const caseId = 2;'});
  assert.deepEqual(plan(root, single, shared, pr).desktop.map(row => row.native), ['full', 'full']);
  const imported = commit({[nativeInput]: 'export const setting = 2;'});
  assert.deepEqual(plan(root, shared, imported, pr).desktop.map(row => row.native), ['full', 'full']);
  const ui = commit({[product]: 'export const screen = 2;'});
  assert.deepEqual(plan(root, imported, ui, pr).desktop.map(row => [row.platform, row.typecheck, row.unit_files, row.bundle, row.runtime_files]), [
    ['linux', true, [unit], true, [canary, runtime]], ['windows', false, [unit], true, [runtime]],
  ]);
  const addon = commit({'crates/native_dep/src/lib.rs': 'pub const EDIT: bool = true;'});
  assert.deepEqual(plan(root, ui, addon, pr).desktop.map(row => [row.platform, row.native, row.runtime_files]), [
    ['linux', 'full', [canary]], ['windows', 'full', []],
  ]);
});

test('full runs schedule every desktop check for its declared platform and the Rust workspace on both OSes', t => {
  const {root, base, commit} = repository(t, {'Cargo.toml': workspace(), ...pkg('leaf'), ...desktop()});
  const workflow = commit({'.github/workflows/ci.yml': 'name: Fixture'});
  const tooling = commit({'tooling/driver/run.mjs': ''});
  const rootManifest = commit({'Cargo.toml': workspace() + '\n[workspace.package]\nedition = "2021"\n'});
  for (const [from, to, event] of [
    ['', base, pr], ['0'.repeat(40), base, pr], ['unreadable', base, pr], [base, workflow, pr],
    [workflow, tooling, pr], [tooling, rootManifest, pr],
    [base, base, {name: 'push', ref: 'refs/heads/main'}], [base, base, {name: 'workflow_dispatch', ref: ''}],
  ] as const) {
    const result = plan(root, from, to, event);
    assert.equal(result.full, true);
    assert.equal(result.lint, true);
    assert.equal(result.theme, true);
    assert.deepEqual(result.go, [linux, windows]);
    assert.equal(result.rust[linux].packages, 'all');
    assert.equal(result.rust[windows].packages, 'all');
    assert.deepEqual(result.desktop.map(row => [row.typecheck, row.units, row.unit_files, row.bundle, row.native, row.runtime_files]), [
      [true, true, [], true, 'full', [canary, runtime]], [true, true, [], true, 'full', [runtime]],
    ]);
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
