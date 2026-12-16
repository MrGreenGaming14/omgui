import assert from 'node:assert/strict';
import {execFileSync, spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, symlinkSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {delimiter, join} from 'node:path';
import {test, type TestContext} from 'node:test';
import {fileURLToPath} from 'node:url';
import {buildInputs, buildOutputs, ensureBuild} from './build.ts';
import {childEnvironment, desktopReady, environment, npmPath, probeLinux, toolchains} from './index.ts';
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
  if (process.platform !== 'win32') {
    mkdirSync(join(root, 'desktop/app'));
    mkdirSync(join(root, 'crates'));
    symlinkSync('../app', join(root, 'desktop/app/directory'));
    symlinkSync('missing', join(root, 'crates/dangling'));
  }
  const result = spawnSync(process.execPath, ['tooling/omgui-dev.mjs', 'doctor', '--json'], {
    cwd: root, encoding: 'utf8', env: {...process.env, XDG_CACHE_HOME: root, PATH: root},
  });
  assert.equal(result.status, 1, result.stderr);
  const report = JSON.parse(result.stdout);
  assert.equal(report.ok, false);
  if (process.platform !== 'win32') {
    for (const [name, message] of [['bundle', /desktop\/app\/directory/], ['addon', /crates\/dangling/]] as const) {
      assert.match(report.tools.find((tool: {name: string}) => tool.name === name).problem, message);
    }
  }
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
  for (const key of ['rust', 'nodeCI', 'nodeRelease', 'nextest', 'sccache', 'golangciLint', 'lean', 'xauth']) {
    writeFileSync(file, JSON.stringify({...data, [key]: 'stable'}));
    assert.throws(() => readPins(root), new RegExp(`Invalid pin for ${key}`));
  }
  for (const key of ['leanUrl', 'ubuntuSnapshot'] as const) {
    writeFileSync(file, JSON.stringify({...data, [key]: data[key].replace('https:', 'http:')}));
    assert.throws(() => readPins(root), /HTTPS download URL/);
  }
});

test('a corrupt download is rejected before extraction or publication', {skip: process.platform !== 'linux' || process.arch !== 'x64'}, t => {
  const target = join(fixture(t), 'node');
  assert.throws(() => install('nodeCI', pins, target, () => false, (_, path) => writeFileSync(path, 'corrupt')), /SHA256 mismatch/);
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
  const binding = {version: '1.0.0', optional: true, os: [process.platform], cpu: [process.arch]};
  assert.equal(desktopReady(root, {...expected, 'node_modules/native': binding}), false);
  assert.equal(desktopReady(root, {...expected, 'node_modules/native': {...binding, cpu: ['other']}}), true);
  expected['node_modules/tsx'].integrity = 'sha512-new';
  assert.equal(desktopReady(root, expected), false);
  expected['node_modules/tsx'] = {version: '1.1.0', integrity: 'sha512-old'};
  assert.equal(desktopReady(root, expected), false);
});

test('the desktop lock requires only the native bindings for the running Linux libc', {
  skip: process.platform !== 'linux' || !['x64', 'arm64'].includes(process.arch),
}, t => {
  const root = fixture(t);
  const modules = join(root, 'node_modules');
  const {packages} = JSON.parse(readFileSync(new URL('../../desktop/package-lock.json', import.meta.url), 'utf8'));
  const report = process.report.getReport();
  assert.ok('header' in report && report.header && typeof report.header === 'object');
  const libc = 'glibcVersionRuntime' in report.header ? 'gnu' : 'musl';
  const installed = Object.create(null);
  for (const [path, pkg] of Object.entries(packages) as [string, {optional?: boolean; os?: string[]; cpu?: string[]}][]) {
    if (!path || (pkg.optional && (!pkg.os?.includes('linux') || !pkg.cpu?.includes(process.arch)))) continue;
    if (path.endsWith(libc === 'gnu' ? '-musl' : '-gnu')) continue;
    installed[path] = pkg;
    mkdirSync(join(root, path), {recursive: true});
    writeFileSync(join(root, path, 'package.json'), '{}');
  }
  mkdirSync(join(modules, '.bin'));
  writeFileSync(join(modules, '.bin/tsx'), '');
  const lock = join(modules, '.package-lock.json');
  writeFileSync(lock, JSON.stringify({packages: installed}));
  assert.equal(desktopReady(root, packages), true);
  for (const name of ['@rolldown/binding', 'lightningcss']) {
    const path = `node_modules/${name}-linux-${process.arch}-${libc}`;
    delete installed[path];
    writeFileSync(lock, JSON.stringify({packages: installed}));
    assert.equal(desktopReady(root, packages), false, path);
    installed[path] = packages[path];
  }
});

test('source edits, untracked files and incomplete builds invalidate desktop artifacts', t => {
  const root = fixture(t);
  const desktop = join(root, 'desktop');
  const write = (file: string, text: string) => {
    const path = join(root, file);
    mkdirSync(join(path, '..'), {recursive: true});
    writeFileSync(path, text);
  };
  write('desktop/app/main.ts', 'first');
  write('crates/example/src/lib.rs', 'first');
  for (const name of ['bundle', 'addon'] as const) {
    const inputs = () => buildInputs(root, name, 'version');
    const initial = inputs();
    const prepare = () => {
      for (const file of buildOutputs(desktop, name)) write(`desktop/${file}`, initial);
    };
    ensureBuild(root, name, 'version', initial, prepare);
    const file = name === 'bundle' ? 'desktop/dist/preload.cjs' : 'desktop/native/omgui_app.node';
    ensureBuild(root, name, 'version', initial, () => assert.fail('unmodified build should be reused'));
    rmSync(join(root, file));
    assert.throws(() => ensureBuild(root, name, 'version', initial), /Missing or stale/);
    ensureBuild(root, name, 'version', initial, prepare);
    write(name === 'bundle' ? 'desktop/app/main.ts' : 'crates/example/src/lib.rs', 'other');
    assert.throws(() => ensureBuild(root, name, 'version', inputs()), /Missing or stale/);
    const edited = inputs();
    write(name === 'bundle' ? 'desktop/features/new/view.ts' : 'desktop/addon/src/new.rs', 'added');
    assert.notEqual(inputs(), edited);
  }
  assert.ok(buildOutputs(desktop, 'addon', 'darwin').includes('native/omgui-files'));
});

test('a broken X server is diagnosed even when the launcher is executable', {skip: process.platform !== 'linux'}, () => {
  assert.throws(() => probeLinux('xvfb', '/bin/false', process.env), /libxfont2.*x11-xkb-utils/);
});

test('empty APT indexes use a checksum-verified snapshot without the Debian epoch', {skip: process.platform !== 'linux' || process.arch !== 'x64'}, t => {
  const root = fixture(t);
  const config = join(root, 'apt.conf');
  const previous = process.env.APT_CONFIG;
  writeFileSync(config, `Dir::State::lists "${root}/empty/";`);
  try {
    process.env.APT_CONFIG = config;
    assert.throws(() => install('xvfb', pins, join(root, 'display'), () => false, (url, path) => {
      assert.ok(url.startsWith(pins.ubuntuSnapshot));
      assert.ok(url.endsWith(`/xvfb_${pins.xvfb.split(':').at(-1)}_amd64.deb`));
      writeFileSync(path, 'untrusted snapshot');
    }), /SHA256 mismatch/);
  } finally {
    if (previous === undefined) delete process.env.APT_CONFIG;
    else process.env.APT_CONFIG = previous;
  }
});

test('a valid concurrent publication wins without replacement', {skip: process.platform !== 'linux' || process.arch !== 'x64'}, t => {
  const root = fixture(t);
  const target = join(root, 'installed');
  const file = join(target, 'bin/actionlint');
  writeFileSync(join(root, 'actionlint'), 'archive member');
  const archive = execFileSync('tar', ['-czf', '-', 'actionlint'], {cwd: root});
  const digest = createHash('sha256').update(archive).digest('hex');
  const data = {...pins, linuxX64Sha256: {...pins.linuxX64Sha256, actionlint: digest}};
  mkdirSync(target);
  writeFileSync(join(target, 'stale'), '');
  const competingLock = () => spawnSync('flock', ['-n', '-E', '87', `${target}.lock`, 'true']).status;
  const inspect = () => {
    assert.equal(competingLock(), 87);
    return existsSync(file) && readFileSync(file, 'utf8') === 'archive member';
  };
  let winner;
  install('actionlint', data, target, inspect, (_, path) => {
    install('actionlint', data, target, inspect, (_, second) => writeFileSync(second, archive));
    winner = statSync(file).ino;
    writeFileSync(path, archive);
  });
  assert.equal(existsSync(join(target, 'stale')), false);
  assert.equal(competingLock(), 0);
  assert.throws(() => install('actionlint', data, target, () => {
    throw new Error('inspection failed');
  }, (_, path) => writeFileSync(path, archive)), /inspection failed/);
  assert.equal(competingLock(), 0);
  assert.equal(statSync(file).ino, winner);
});

test('merged /usr aliases satisfy Debian package checks', {
  skip: process.platform !== 'linux' || !existsSync('/bin/xauth') || !existsSync('/usr/bin/dpkg-query'),
}, t => {
  const version = spawnSync('dpkg-query', ['-W', '-f=${Version}', 'xauth'], {encoding: 'utf8'});
  if (version.status !== 0) return t.skip('xauth is not managed by dpkg');
  const {PATH, XDG_CACHE_HOME} = process.env;
  try {
    process.env.PATH = '/bin:/usr/bin';
    process.env.XDG_CACHE_HOME = fixture(t);
    const [tool] = toolchains({...pins, xauth: version.stdout}, ['xauth'], false);
    assert.equal(tool.ok, true, tool.problem ?? '');
    assert.equal(tool.path, '/bin/xauth');
  } finally {
    process.env.PATH = PATH;
    if (XDG_CACHE_HOME === undefined) delete process.env.XDG_CACHE_HOME;
    else process.env.XDG_CACHE_HOME = XDG_CACHE_HOME;
  }
});

test('Windows child processes get one search path and support both npm shims', t => {
  const env = childEnvironment({PATH: 'pinned'}, {Path: 'host', path: 'other', TEMP: 'tmp'}, 'win32');
  assert.deepEqual(env, {PATH: 'pinned', TEMP: 'tmp'});
  const root = fixture(t);
  for (const name of ['npm.cmd', 'npm.exe']) {
    const path = join(root, name);
    writeFileSync(path, '', {mode: 0o755});
    assert.equal(npmPath(join(root, 'node.exe'), 'win32'), path);
    rmSync(path);
  }
});

test('both Node roles search past a nonmatching binary', {skip: process.platform === 'win32'}, t => {
  const root = fixture(t);
  const first = join(root, 'first');
  const second = join(root, 'second');
  for (const dir of [first, second]) {
    mkdirSync(dir);
    symlinkSync('/bin/true', join(dir, 'npm'));
  }
  symlinkSync('/bin/false', join(first, 'node'));
  symlinkSync(process.execPath, join(second, 'node'));
  const path = process.env.PATH;
  const cache = process.env.XDG_CACHE_HOME;
  try {
    process.env.XDG_CACHE_HOME = root;
    process.env.PATH = [first, second].join(delimiter);
    const version = process.versions.node;
    const tools = toolchains({...pins, nodeCI: version, nodeRelease: version}, ['nodeCI', 'nodeRelease'], false);
    assert.deepEqual(tools.map(tool => tool.path), [join(second, 'node'), join(second, 'node')]);
    assert.equal(environment(tools, process.env.PATH).PATH.split(delimiter)[0], second);
  } finally {
    process.env.PATH = path;
    if (cache === undefined) delete process.env.XDG_CACHE_HOME;
    else process.env.XDG_CACHE_HOME = cache;
  }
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
  const system = [tool('nodeCI', '/usr/bin/node'), tool('rust', join(rust, 'rustc'))];
  assert.deepEqual(environment(system, '', cache).PATH.split(delimiter), [rust, '/usr/bin']);
  assert.deepEqual(environment(system, ['', ...inherited, ''].join(delimiter), cache).PATH.split(delimiter),
    [rust, '/usr/bin', '/local/bin']);
});
