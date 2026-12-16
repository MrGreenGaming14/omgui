import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {cpSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {delimiter, join} from 'node:path';
import {test, type TestContext} from 'node:test';
import {fileURLToPath} from 'node:url';
import {desktopReady, environment} from './index.ts';
import {install, readPins} from './install.ts';

const pins = readPins(fileURLToPath(new URL('../../', import.meta.url)));

function fixture(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), 'omgui-doctor-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  return root;
}

test('doctor diagnoses missing desktop dependencies from a fresh checkout without tsx', t => {
  const root = fixture(t);
  for (const path of ['tooling/omgui-dev.mjs', 'tooling/doctor', 'tooling/toolchains.json', pins.goMod, 'desktop/package-lock.json']) {
    cpSync(new URL(`../../${path}`, import.meta.url), join(root, path), {recursive: true});
  }
  const result = spawnSync(process.execPath, ['tooling/omgui-dev.mjs', 'doctor', '--json'], {
    cwd: root, encoding: 'utf8', env: {...process.env, XDG_CACHE_HOME: root, PATH: root},
  });
  assert.equal(result.status, 1, result.stderr);
  const report = JSON.parse(result.stdout);
  assert.equal(report.ok, false);
  assert.match(report.tools.find((tool: {name: string}) => tool.name === 'desktop').problem, /node tooling\/omgui-dev\.mjs doctor --fix/);
  assert.equal(existsSync(join(root, 'desktop/node_modules')), false);
});

test('pins follow the module toolchain and reject floating versions', t => {
  const root = fixture(t);
  mkdirSync(join(root, 'tooling'));
  const file = join(root, 'tooling/toolchains.json');
  const data = {...pins, goMod: 'example.mod'};
  writeFileSync(file, JSON.stringify(data));
  writeFileSync(join(root, data.goMod), 'go 1.2.3\ntoolchain go1.2.4\n');
  assert.equal(readPins(root).go, '1.2.4');
  writeFileSync(join(root, data.goMod), 'go 1.2.5\n');
  assert.equal(readPins(root).go, '1.2.5');
  writeFileSync(file, JSON.stringify({...data, rust: 'stable'}));
  assert.throws(() => readPins(root), /Invalid pin for rust/);
});

test('a corrupt download is rejected before extraction or publication', {skip: process.platform !== 'linux' || process.arch !== 'x64'}, t => {
  const target = join(fixture(t), 'node');
  assert.throws(() => install('nodeCI', pins, target, (_, path) => writeFileSync(path, 'corrupt')), /SHA256 mismatch/);
  assert.equal(existsSync(target), false);
});

test('missing packages, changed integrity and stale versions invalidate the installed tree', t => {
  const root = fixture(t);
  const modules = join(root, 'node_modules');
  const expected = {'node_modules/tsx': {version: '1.0.0', integrity: 'sha512-old'}};
  assert.equal(desktopReady(root, expected), false);
  mkdirSync(join(modules, '.bin'), {recursive: true});
  mkdirSync(join(modules, 'tsx'));
  writeFileSync(join(modules, '.bin/tsx'), '');
  writeFileSync(join(modules, '.package-lock.json'), JSON.stringify({packages: expected}));
  assert.equal(desktopReady(root, expected), false);
  writeFileSync(join(modules, 'tsx/package.json'), '{}');
  assert.equal(desktopReady(root, expected), true);
  expected['node_modules/tsx'].integrity = 'sha512-new';
  assert.equal(desktopReady(root, expected), false);
  expected['node_modules/tsx'] = {version: '1.1.0', integrity: 'sha512-old'};
  assert.equal(desktopReady(root, expected), false);
});

test('CI Node wins over release and host binaries without losing the inherited search path', () => {
  const tool = (name: string, path: string) => ({name, path, version: '1.2.3', ok: true, problem: null});
  const cache = join('/cache', 'tools');
  const ci = join(cache, 'ci/bin');
  const rust = join(cache, 'rust/bin');
  const tools = [tool('nodeRelease', join(cache, 'release/bin/node')), tool('nodeCI', join(ci, 'node')), tool('rust', join(rust, 'rustc')),
    tool('xauth', '/usr/bin/xauth'), {...tool('lean', join(cache, 'broken/bin/lean')), ok: false}];
  const inherited = ['/local/bin', '/usr/bin'];
  const env = environment(tools, [...inherited, ci].join(delimiter), cache);
  assert.deepEqual(env.PATH.split(delimiter), [ci, rust, ...inherited]);
});
