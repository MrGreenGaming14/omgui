import {execFileSync, spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {accessSync, constants, existsSync, lstatSync, readFileSync} from 'node:fs';
import {homedir} from 'node:os';
import {delimiter, dirname, join, sep} from 'node:path';
import {archives, install, readPins, type Key, type Versions} from './install.ts';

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
  const bins = tools.filter(tool => tool.ok && tool.name !== 'nodeRelease' && tool.path.startsWith(cache + sep))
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
    const system = (process.env.PATH ?? '').split(delimiter).map(dir => join(dir, file)).find(candidate => existsSync(candidate));
    if (system && matches(key, versions, system)) return {name: key, version, path: system, ok: true, problem: null};
    return check(key, version, path, () => {
      if (!fix) throw new Error(`Missing ${key} ${version}; run node tooling/omgui-dev.mjs doctor --fix`);
      install(key, versions, target);
      if (!ready()) throw new Error(`Expected ${binary} ${version} at ${path}`);
    });
  }
  return {name: key, version, path, ok: true, problem: null};
}

type Packages = Record<string, {version: string; integrity?: string; optional?: boolean}>;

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
    if (!path || (pkg.optional && !installed[path])) continue;
    if (installed[path]?.version !== pkg.version || installed[path].integrity !== pkg.integrity ||
        !existsSync(join(desktop, path, 'package.json'))) return false;
  }
  return Object.keys(installed).every(path => Object.hasOwn(expected, path));
}

export function toolchains(versions: Versions, keys: Key[], fix: boolean) {
  const cache = cacheRoot();
  return keys.map(key => provision(key, versions, cache, fix));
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
    npm('ci', '--ignore-scripts');
    if (!desktopReady(desktop, packages)) throw new Error('Installed desktop dependencies do not match package-lock.json');
  });
  tools.push(deps);
  const electron = packages['node_modules/electron'].version;
  const executable = process.platform === 'win32' ? 'electron.exe' : process.platform === 'darwin' ? 'Electron.app/Contents/MacOS/Electron' : 'electron';
  const outputs = [
    {name: 'electron', version: electron, paths: [`node_modules/electron/dist/${executable}`, 'node_modules/electron/path.txt'], args: ['run', 'postinstall']},
    {name: 'bundle', version: digest, paths: ['dist/main.cjs', 'dist/renderer/index.html'], args: ['run', 'build']},
    {name: 'addon', version: versions.rust, paths: ['native/omgui_app.node', process.platform === 'win32' ? 'native/omgui-bridge.exe' : 'native/omgui-bridge'],
      args: ['run', 'build:native', '--', '--profile', 'ci']},
  ];
  for (const {name, version, paths, args} of outputs) {
    const ready = () => paths.every(file => existsSync(join(desktop, file)));
    tools.push(check(name, version, join(desktop, paths[0]), () => {
      if (ready()) return;
      if (fix && deps.ok && (name !== 'addon' || tools.find(tool => tool.name === 'rust')?.ok)) npm(...args);
      if (!ready()) throw new Error(`Missing ${name}; run npm ${args.join(' ')} in desktop`);
    }));
  }
  return {ok: tools.every(tool => tool.ok), tools, env};
}
