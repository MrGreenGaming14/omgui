import {execFileSync, spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {accessSync, constants, existsSync, lstatSync, readFileSync, realpathSync, statSync} from 'node:fs';
import {homedir} from 'node:os';
import {delimiter, dirname, join, sep} from 'node:path';
import {archives, install, readPins, sha256, type Key, type Versions} from './install.ts';
import {buildInputs, ensureBuild} from './build.ts';

type Tool = {name: string; version: string; path: string; ok: boolean; problem: string | null};
export type Report = {ok: boolean; tools: Tool[]; env: Record<string, string>};

function check(name: string, version: string, path: string, run: () => void | string): Tool {
  try {
    const actual = run();
    return {name, version: actual ?? version, path, ok: true, problem: null};
  } catch (error) {
    return {name, version, path, ok: false, problem: (error as Error).message};
  }
}

function cacheRoot() {
  return join(process.env.XDG_CACHE_HOME || join(homedir(), '.cache'), 'omgui-dev');
}

export function environment(tools: Tool[], inherited: string, cache = cacheRoot()) {
  const bins = new Set<string>();
  for (const tool of tools) {
    if (tool.ok && tool.name !== 'nodeRelease' && !archives[tool.name as Key]?.file && tool.path.startsWith(cache + sep)) bins.add(dirname(tool.path));
  }
  for (const dir of inherited.split(delimiter)) if (dir) bins.add(dir);
  const node = tools.find(tool => tool.ok && tool.name === 'nodeCI');
  if (node) bins.add(dirname(node.path));
  return {PATH: [...bins].join(delimiter), GOTOOLCHAIN: 'local'};
}

export function childEnvironment(env: Report['env'], inherited = process.env, platform = process.platform) {
  const child = {...inherited, ...env};
  if (platform === 'win32') {
    for (const key of Object.keys(child)) if (key !== 'PATH' && key.toUpperCase() === 'PATH') delete child[key];
  }
  return child;
}

export function npmPath(node: string, platform = process.platform) {
  const names = platform === 'win32' ? ['npm.exe', 'npm.cmd'] : ['npm'];
  for (const name of names) {
    const path = join(dirname(node), name);
    if (executable(path)) return path;
  }
}

function executable(path: string) {
  try {
    accessSync(path, constants.X_OK);
    return statSync(path).isFile();
  } catch (error) {
    if (['ENOENT', 'EACCES'].includes((error as NodeJS.ErrnoException).code!)) return false;
    throw error;
  }
}

function runTool(path: string, args: string[], env = process.env, timeout?: number) {
  return spawnSync(path, args, {encoding: 'utf8', env, timeout});
}

type Runner = (path: string, args: string[], env?: NodeJS.ProcessEnv, timeout?: number) => {
  status: number | null; stdout: string; stderr: string; error?: Error;
};
type Host = {platform: NodeJS.Platform; systemBin: string; run: Runner};

function matches(key: Key, versions: Versions, path: string, {platform, systemBin, run}: Host, cached = false) {
  const {deb, args} = archives[key];
  if (!executable(path)) return false;
  const suffix = platform === 'win32' ? '.exe' : '';
  if (key === 'rust' && !executable(join(dirname(path), `cargo${suffix}`))) return false;
  if ((key === 'nodeCI' || key === 'nodeRelease') && !npmPath(path, platform)) return false;
  if (key === 'xvfb' && !executable(join(dirname(path), 'Xvfb'))) return false;
  if (deb) {
    if (cached) return true;
    const result = run('dpkg-query', ['-W', '-f=${Version}', key]);
    const system = join(systemBin, archives[key].binary);
    return result.status === 0 && result.stdout === versions[key] && existsSync(system) && realpathSync(path) === realpathSync(system);
  }
  const env: NodeJS.ProcessEnv = {...process.env, GOTOOLCHAIN: 'local'};
  if (key === 'machete') env.CARGO ??= 'cargo';
  const result = run(path, args ?? ['--version'], env);
  if (key === 'java') return result.status === 0 && result.stderr.match(/Temurin-(\d+\.\d+\.\d+\+\d+)\b/)?.[1] === versions[key];
  return result.status === 0 && result.stdout.match(/\d+\.\d+\.\d+/)?.[0] === versions[key];
}

function provision(key: Key, versions: Versions, cache: string, fix: boolean, host: Host) {
  const {deb, binary} = archives[key];
  const version = versions[key];
  const target = join(cache, `${key}-${encodeURIComponent(version)}`);
  const file = host.platform === 'win32' ? `${binary}.exe` : binary;
  const path = archives[key].file ? join(target, binary) : join(target, deb ? 'usr/bin' : 'bin', file);
  const stamp = join(target, '.sha256');
  const ready = () => {
    try {
      if (archives[key].file) return sha256(path) === versions.linuxX64Sha256[key];
      return readFileSync(stamp, 'utf8') === versions.linuxX64Sha256[key] && matches(key, versions, path, host, true);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === 'ENOENT') return false;
      throw error;
    }
  };
  if (!ready()) {
    for (const dir of archives[key].file ? [] : (process.env.PATH ?? '').split(delimiter)) {
      if (!dir) continue;
      const system = join(dir, file);
      if (!existsSync(system)) continue;
      if (system !== path && matches(key, versions, system, host)) return {name: key, version, path: system, ok: true, problem: null};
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

type Packages = Record<string, {version: string; integrity?: string; optional?: boolean; os?: string[]; cpu?: string[]; libc?: string[]}>;

function linuxLibc() {
  const report = process.report.getReport();
  if (!('header' in report && report.header && typeof report.header === 'object')) throw new Error('Cannot determine Linux libc');
  return 'glibcVersionRuntime' in report.header ? 'glibc' : 'musl';
}

export function desktopReady(desktop: string, expected: Packages, {platform, arch, detectLibc = linuxLibc}: {
  platform: NodeJS.Platform; arch: string; detectLibc?: () => string;
} = process) {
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
  let libc: string | undefined;
  for (const [path, pkg] of Object.entries(expected)) {
    if (!path) continue;
    if (pkg.optional && !installed[path]) {
      if (!pkg.os && !pkg.cpu && !pkg.libc) continue;
      if (pkg.os && !pkg.os.includes(platform)) continue;
      if (pkg.cpu && !pkg.cpu.includes(arch)) continue;
      if (platform === 'linux') {
        const suffix = /-linux-[^-]+-(gnu|musl)$/.exec(path)?.[1];
        const supported = pkg.libc ?? (suffix && [suffix === 'gnu' ? 'glibc' : suffix]);
        if (supported && !supported.includes(libc ??= detectLibc())) continue;
      }
      return false;
    }
    if (installed[path]?.version !== pkg.version || installed[path].integrity !== pkg.integrity ||
        !existsSync(join(desktop, path, 'package.json'))) return false;
  }
  return Object.keys(installed).every(path => Object.hasOwn(expected, path));
}

export function probeLinux(name: string, path: string, env: NodeJS.ProcessEnv, run: Runner = runTool) {
  const args = name === 'xvfb' ? ['-a', '/bin/sh', '-c', 'test -S "/tmp/.X11-unix/X${DISPLAY#:}"'] :
    name === 'strace' ? ['-o', '/dev/null', '/bin/true'] : ['-V'];
  const result = run(path, args, env, 15_000);
  if (result.status !== 0) {
    const hint = name === 'xvfb' ? 'Check xauth, libxfont2 and x11-xkb-utils.' :
      name === 'strace' ? 'Check ptrace permissions.' : 'Check X11 runtime libraries.';
    throw new Error(`${name} failed its runtime probe. ${hint} ${result.error?.message ?? result.stderr.trim()}`);
  }
}

export function toolchains(versions: Versions, keys: Key[], fix: boolean, host: Host = {systemBin: '/usr/bin', platform: process.platform, run: runTool}) {
  const cache = cacheRoot();
  const tools = keys.map(key => provision(key, versions, cache, fix, host));
  const env = childEnvironment(environment(tools, process.env.PATH ?? '', cache));
  return tools.map((tool, index) => tool.ok && archives[keys[index]].deb
    ? check(tool.name, tool.version, tool.path, () => probeLinux(tool.name, tool.path, env, host.run)) : tool);
}

export function doctor(root: string, {fix = false} = {}): Report {
  const versions = readPins(root);
  const keys = (Object.keys(archives) as Key[]).filter(key => process.platform === 'linux' || !(archives[key].deb || ['lean', 'java', 'tla'].includes(key)));
  const tools = toolchains(versions, keys, fix);
  const env = environment(tools, process.env.PATH ?? '');
  const desktop = join(root, 'desktop');
  const node = tools.find(tool => tool.name === 'nodeCI' && tool.ok);
  const npm = (...args: string[]) => {
    const path = node && npmPath(node.path);
    if (!path) throw new Error('Requires CI Node with npm');
    const shell = path.endsWith('.cmd');
    execFileSync(shell ? 'npm.cmd' : path, args, {cwd: desktop, env: childEnvironment(env), stdio: ['ignore', 2, 2], shell});
  };
  const lock = readFileSync(join(desktop, 'package-lock.json'));
  const digest = createHash('sha256').update(lock).digest('hex');
  const packages: Packages = JSON.parse(lock.toString()).packages;
  const modules = join(desktop, 'node_modules');
  const deps = check('desktop', digest, modules, () => {
    if (desktopReady(desktop, packages)) return;
    if (!fix) throw new Error('Missing or stale desktop dependencies; run node tooling/omgui-dev.mjs doctor --fix');
    if (lstatSync(modules, {throwIfNoEntry: false})?.isSymbolicLink()) throw new Error(`Remove the stale symlink at ${modules} before running npm ci`);
    npm('ci', '--ignore-scripts', '--include=optional');
    if (!desktopReady(desktop, packages)) throw new Error('Installed desktop dependencies do not match package-lock.json');
  });
  tools.push(deps);
  const electron = packages['node_modules/electron'].version;
  const executable = process.platform === 'win32' ? 'electron.exe' : process.platform === 'darwin' ? 'Electron.app/Contents/MacOS/Electron' : 'electron';
  const binary = join(modules, 'electron/dist', executable);
  const canBuild = fix && deps.ok && node && !lstatSync(modules).isSymbolicLink();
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
    const path = join(desktop, native ? 'native/omgui_app.node' : 'dist/main.cjs');
    const build = native ? () => npm('run', 'build:native', '--', '--profile', 'ci') : () => npm('run', 'build');
    const allowed = canBuild && (!native || tools.find(tool => tool.name === 'rust')?.ok);
    tools.push(check(name, version, path, () => {
      const input = buildInputs(root, name, version);
      ensureBuild(root, name, version, input, allowed ? build : undefined);
      return input;
    }));
  }
  return {ok: tools.every(tool => tool.ok), tools, env};
}
