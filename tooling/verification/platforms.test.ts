import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {test} from 'node:test';
import {check, repository} from './repository.ts';

test('a third CI runner gets desktop, native and Go coverage and independently certified Rust selection', async t => {
  const runners = {linux: 'ubuntu-24.04', windows: 'windows-latest', macos: 'macos-latest'};
  const previous = process.env.CI_RUNNERS;
  process.env.CI_RUNNERS = JSON.stringify(runners);
  t.after(() => {
    if (previous === undefined) delete process.env.CI_RUNNERS;
    else process.env.CI_RUNNERS = previous;
  });
  const {certificate, schedule} = await import('./certificate.ts');
  const {inventory} = await import('./inventory.ts');
  const {analyze} = await import('./plan.ts');
  const lean = !spawnSync('lean', ['--version']).error;
  const pr = {name: 'pull_request', ref: ''};
  const native = 'desktop/features/sample/native/binding.test.mjs';
  const {root, base, commit} = repository(t, {
    'Cargo.toml': '[workspace]\nmembers = ["crates/sample"]\nresolver = "2"\n',
    'crates/sample/Cargo.toml': '[package]\nname = "sample"\nversion = "0.1.0"\n',
    'crates/sample/src/lib.rs': '#[test] fn unit() {}',
    'crates/sample/tests/added.rs': '#[test] fn integration() {}',
    'desktop/app/main.test.ts': '',
    [native]: "export const platforms = ['linux', 'darwin'];",
    'netd/go.mod': 'module example.org/netd\ngo 1.22\n',
    'netd/main.go': 'package netd',
    'netd/platform_darwin_test.go': 'package netd\nimport "testing"\nfunc TestPlatform(t *testing.T) {}',
  });
  const shared = commit({'crates/sample/src/lib.rs': '#[test] fn shared() {}'});
  const plain = analyze(root, base, shared, pr);
  assert.deepEqual(plain.plan.rust[runners.linux].packages, ['sample']);
  assert.deepEqual(plain.plan.rust[runners.macos], plain.plan.rust[runners.linux]);
  assert.equal(plain.plan.rust[runners.windows], undefined);
  const raw = inventory(root);
  const selected = certificate(raw, plain, schedule(plain.plan));
  if (lean) check(root, selected);
  delete plain.plan.rust[runners.macos];
  const missing = certificate(raw, plain, schedule(plain.plan));
  if (lean) check(root, missing, /Not selected: macos cargo:sample:units/);

  const full = analyze(root, '', shared, pr);
  for (const os of Object.values(runners)) assert.equal(full.plan.rust[os].packages, 'all');
  const matrix = schedule(full.plan);
  assert.ok(!matrix.outputs.go_os.includes(runners.macos));
  assert.ok(!matrix.outputs.rust_os.includes(runners.macos));
  assert.ok(!matrix.outputs.desktop.some(row => row.os === runners.macos));
  assert.equal(matrix.outputs.macos?.os, runners.macos);
  assert.equal(matrix.outputs.macos?.go, true);
  assert.equal(matrix.outputs.macos?.rust, true);
  const row = matrix.outputs.macos?.desktop;
  assert.ok(row?.units && row.addon && row.native === 'full' && !row.smoke);
  const cert = certificate(raw, full, matrix);
  assert.match(cert.inventory.find(i => i.path.endsWith('platform_darwin_test.go'))!.claim, /^macos go:/);
  const ids = cert.obligations.filter(o => o.platform === 'macos' && o.selected).map(o => o.id);
  for (const id of [native, 'desktop/app/main.test.ts', 'cargo:sample:units', 'cargo:sample:integrations']) assert.ok(ids.includes(`macos ${id}`));
  if (lean) check(root, cert);
  matrix.outputs.macos!.rust_done.push('units');
  assert.throws(() => certificate(raw, full, matrix), /Not wired: macos cargo:sample:units/);
  matrix.outputs.macos!.rust_done.pop();
  matrix.outputs.macos!.go = false;
  assert.throws(() => certificate(raw, full, matrix), /Not wired: macos go:.*platform_darwin_test\.go/);

  const scenario = 'desktop/features/sample/verify/unsupported.runtime.mjs';
  const head = commit({[scenario]: "export const platforms = ['darwin']; export async function run() {}"});
  assert.throws(() => analyze(root, shared, head, pr), /platforms.*unique/);
});
