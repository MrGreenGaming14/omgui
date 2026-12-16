import {execFileSync, spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {accessSync, constants, existsSync, lstatSync, readFileSync} from 'node:fs';
import {homedir} from 'node:os';
import {delimiter, dirname, join, sep} from 'node:path';
import {archives, install, readPins, type Key, type Versions} from './install.ts';
import {buildInputs, ensureBuild} from './build.ts';

type Tool = {name: string; version: string; path: string; ok: boolean; problem: string | null};
export type Report = {ok: boolean; tools: Tool[]; env: Record<string, string>};

function check(name: string, version: string, path: string, run: () => void): Tool {
  try {
    run();
    return {name, version, path, ok: true, problem: null};
  } catch (error) {
    return {name, version, path, ok: false, problem: (error as Error).message};
  }
}

function cacheRoot() {
  return join(process.env.XDG_CACHE_HOME || join(homedir(), '.cache'), 'omgui-dev');
}

export function environment(tools: Tool[], inherited: string, cache = cacheRoot()) {
  const bins = tools.filter(tool => tool.ok && tool.name !== 'nodeRelease' && (tool.name === 'nodeCI' || tool.path.startsWith(cache + sep)))
    .map(tool => dirname(tool.path));
  return {PATH: [...new Set([...bins, ...inherited.split(delimiter)])].join(delimiter), GOTOOLCHAIN: 'local'};
}

function executable(path: string) {
  try {
    accessSync(path, constants.X_OK);
    return true;
  } catch (error) {
    if (['ENOENT', 'EACCES'].includes((error as NodeJS.ErrnoException).code!)) return false;
    throw error;
  }
}

function matches(key: Key, versions: Versions, path: string, cached = false) {
  const {deb, args} = archives[key];
  if (!executable(path)) return false;
  const suffix = process.platform === 'win32' ? '.exe' : '';
  if (key === 'rust' && !executable(join(dirname(path), `cargo${suffix}`))) return false;
  if ((key === 'nodeCI' || key === 'nodeRelease') && !executable(join(dirname(path), process.platform === 'win32' ? 'npm.cmd' : 'npm'))) return false;
  if (key === 'xvfb' && !executable(join(dirname(path), 'Xvfb'))) return false;
  if (deb) {
    if (cached) return true;
    const result = spawnSync('dpkg-query', ['-W', '-f=${Version}', key], {encoding: 'utf8'});
    return path === `/usr/bin/${archives[key].binary}` && result.stdout === versions[key];
  }
  const result = spawnSync(path, args ?? ['--version'], {encoding: 'utf8', env: {...process.env, GOTOOLCHAIN: 'local'}});
  return result.status === 0 && result.stdout.match(/\d+\.\d+\.\d+/)?.[0] === versions[key];
}

function provision(key: Key, versions: Versions, cache: string, fix: boolean) {
  const {deb, binary} = archives[key];
  const version = versions[key];
  const target = join(cache, `${key}-${encodeURIComponent(version)}`);
  const file = process.platform === 'win32' ? `${binary}.exe` : binary;
  const path = join(target, deb ? 'usr/bin' : 'bin', file);
  const stamp = join(target, '.sha256');
  const ready = () => existsSync(stamp) && readFileSync(stamp, 'utf8') === versions.linuxX64Sha256[key] &&
    matches(key, versions, path, true);
  if (!ready()) {
    for (const dir of (process.env.PATH ?? '').split(delimiter)) {
      if (!dir) continue;
      const system = join(dir, file);
      if (!existsSync(system)) continue;
      if (system !== path && matches(key, versions, system)) return {name: key, version, path: system, ok: true, problem: null};
      if (key !== 'nodeCI' && key !== 'nodeRelease') break;
    }
    return check(key, version, path, () => {
      if (!fix) throw new Error(`Missing ${key} ${version}; run node tooling/omgui-dev.mjs doctor --fix`);
      install(key, versions, target, ready);
      if (!ready()) throw new Error(`Expected ${binary} ${version} at ${path}`);
    });
  }
  return {name: key, version, path, ok: true, problem: null};
}

type Packages = Record<string, {version: string; integrity?: string; optional?: boolean; os?: string[]; cpu?: string[]}>;

export function desktopReady(desktop: string, expected: Packages) {
  const modules = join(desktop, 'node_modules');
  const lock = join(modules, '.package-lock.json');
  if (!existsSync(join(modules, '.bin/tsx')) || !existsSync(lock)) return false;
  let installed: Packages;
  try {
    installed = JSON.parse(readFileSync(lock, 'utf8')).packages;
  } catch (error) {
    if (error instanceof SyntaxError) return false;
    throw error;
  }
  if (!installed) return false;
  for (const [path, pkg] of Object.entries(expected)) {
    if (!path) continue;
    if (pkg.optional && !installed[path]) {
      if (!pkg.os && !pkg.cpu) continue;
      if (pkg.os && !pkg.os.includes(process.platform)) continue;
      if (pkg.cpu && !pkg.cpu.includes(process.arch)) continue;
      return false;
    }
    if (installed[path]?.version !== pkg.version || installed[path].integrity !== pkg.integrity ||
        !existsSync(join(desktop, path, 'package.json'))) return false;
  }
  return Object.keys(installed).every(path => Object.hasOwn(expected, path));
}

export function probeLinux(name: string, path: string, env: NodeJS.ProcessEnv) {
  const args = name === 'xvfb' ? ['-a', '/bin/sh', '-c', 'test -S "/tmp/.X11-unix/X${DISPLAY#:}"'] :
    name === 'strace' ? ['-o', '/dev/null', '/bin/true'] : ['-V'];
  const result = spawnSync(path, args, {env, encoding: 'utf8', timeout: 15_000});
  if (result.status !== 0) {
    const hint = name === 'xvfb' ? 'Check xauth, libxfont2 and x11-xkb-utils.' :
      name === 'strace' ? 'Check ptrace permissions.' : 'Check X11 runtime libraries.';
    throw new Error(`${name} failed its runtime probe. ${hint} ${result.error?.message ?? result.stderr.trim()}`);
  }
}

export function toolchains(versions: Versions, keys: Key[], fix: boolean) {
  const cache = cacheRoot();
  const tools = keys.map(key => provision(key, versions, cache, fix));
  const env = {...process.env, ...environment(tools, process.env.PATH ?? '', cache)};
  return tools.map((tool, index) => tool.ok && archives[keys[index]].deb
    ? check(tool.name, tool.version, tool.path, () => probeLinux(tool.name, tool.path, env)) : tool);
}

export function doctor(root: string, {fix = false} = {}): Report {
  const versions = readPins(root);
  const keys = (Object.keys(archives) as Key[]).filter(key => process.platform === 'linux' || !(archives[key].deb || key === 'lean'));
  const tools = toolchains(versions, keys, fix);
  const env = environment(tools, process.env.PATH ?? '');
  const desktop = join(root, 'desktop');
  const npm = (...args: string[]) => execFileSync(process.platform === 'win32' ? 'npm.cmd' : 'npm', args,
    {cwd: desktop, env: {...process.env, ...env}, stdio: ['ignore', 2, 2], shell: process.platform === 'win32'});
  const lock = readFileSync(join(desktop, 'package-lock.json'));
  const digest = createHash('sha256').update(lock).digest('hex');
  const packages: Packages = JSON.parse(lock.toString()).packages;
  const modules = join(desktop, 'node_modules');
  const deps = check('desktop', digest, modules, () => {
    if (desktopReady(desktop, packages)) return;
    if (!fix) throw new Error('Missing or stale desktop dependencies; run node tooling/omgui-dev.mjs doctor --fix');
    if (lstatSync(modules, {throwIfNoEntry: false})?.isSymbolicLink()) throw new Error(`Remove the stale symlink at ${modules} before running npm ci`);
    if (!tools.find(tool => tool.name === 'nodeCI')?.ok) throw new Error('Requires CI Node');
    npm('ci', '--ignore-scripts', '--include=optional');
    if (!desktopReady(desktop, packages)) throw new Error('Installed desktop dependencies do not match package-lock.json');
  });
  tools.push(deps);
  const electron = packages['node_modules/electron'].version;
  const executable = process.platform === 'win32' ? 'electron.exe' : process.platform === 'darwin' ? 'Electron.app/Contents/MacOS/Electron' : 'electron';
  const binary = join(modules, 'electron/dist', executable);
  const canBuild = fix && deps.ok && tools.find(tool => tool.name === 'nodeCI')?.ok && !lstatSync(modules).isSymbolicLink();
  tools.push(check('electron', electron, binary, () => {
    const ready = () => existsSync(binary) && existsSync(join(modules, 'electron/path.txt')) &&
      existsSync(join(modules, 'electron/dist/version')) && readFileSync(join(modules, 'electron/dist/version'), 'utf8').trim() === electron;
    if (ready()) return;
    if (canBuild) npm('run', 'postinstall');
    if (!ready()) throw new Error('Missing or stale Electron; run node tooling/omgui-dev.mjs doctor --fix');
  }));
  for (const name of ['bundle', 'addon'] as const) {
    const native = name === 'addon';
    const version = native ? `${versions.nodeCI}:${versions.rust}` : versions.nodeCI;
    const input = buildInputs(root, name, version);
    const path = join(desktop, native ? 'native/omgui_app.node' : 'dist/main.cjs');
    const build = native ? () => npm('run', 'build:native', '--', '--profile', 'ci') : () => npm('run', 'build');
    const allowed = canBuild && (!native || tools.find(tool => tool.name === 'rust')?.ok);
    tools.push(check(name, input, path, () => ensureBuild(root, name, version, input, allowed ? build : undefined)));
  }
  return {ok: tools.every(tool => tool.ok), tools, env};
}
