import { spawn, spawnSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { mkdir, mkdtemp, rm, stat } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, dirname, isAbsolute, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';

export const REQUIRED_DRIVER_CHECKS = [
  'sandbox-isolation',
  'ipc-bridge',
  'permissions',
  'downloads',
  'navigation',
  'popups',
  'approved',
];

export const DEFAULT_DRIVER_TIMEOUT_MS = 90_000;
export const DEFAULT_PACKAGED_TIMEOUT_MS = 35_000;
export const MAX_CAPTURE_BYTES = 65_536;

export function validateExecutablePath(raw, platform = process.platform) {
  if (platform !== 'win32' && platform !== 'linux') {
    throw new Error(`Packaged security checks support Windows and Linux, not ${platform}`);
  }
  if (typeof raw !== 'string' || raw.length === 0) {
    throw new Error('Usage: node desktop/build/packaged-security.mjs <absolute path to extracted omgui[.exe]>');
  }
  if (!isAbsolute(raw)) throw new Error('The packaged executable path must be absolute');
  const expected = platform === 'win32' ? 'omgui.exe' : 'omgui';
  const actual = basename(raw);
  const matches = platform === 'win32' ? actual.toLowerCase() === expected : actual === expected;
  if (!matches) throw new Error(`Expected the extracted ${expected} executable, got ${actual}`);
  return resolve(raw);
}

export async function inspectPackagedApp(executable, platform = process.platform) {
  const info = await stat(executable).catch(error => {
    if (error.code === 'ENOENT') throw new Error('The packaged executable does not exist');
    throw error;
  });
  if (!info.isFile()) throw new Error('The packaged executable is not a file');
  if (platform !== 'win32' && (info.mode & 0o111) === 0) throw new Error('The packaged executable is not executable');
  const root = dirname(executable);
  const appDir = join(root, 'resources', 'app');
  const required = [
    'package.json',
    'dist/main.cjs',
    'dist/preload.cjs',
    'dist/renderer/index.html',
    'dist/renderer/index.js',
    'native/omgui_app.node',
  ];
  for (const relative of required) {
    const file = await stat(join(appDir, relative)).catch(() => null);
    if (!file?.isFile()) throw new Error(`Missing packaged file: resources/app/${relative}`);
  }
  let manifest;
  try {
    manifest = JSON.parse(readFileSync(join(appDir, 'package.json'), 'utf8'));
  } catch {
    throw new Error('Packaged resources/app/package.json is not valid JSON');
  }
  if (!manifest || typeof manifest.main !== 'string' || manifest.main !== 'dist/main.cjs') {
    throw new Error('Packaged manifest must load dist/main.cjs');
  }
  return {
    executable,
    root,
    appDir,
    manifest,
    main: join(appDir, 'dist', 'main.cjs'),
    preload: join(appDir, 'dist', 'preload.cjs'),
    renderer: join(appDir, 'dist', 'renderer', 'index.html'),
    nativeAddon: join(appDir, 'native', 'omgui_app.node'),
  };
}

export function expectedRendererUrl(appDir) {
  return pathToFileURL(join(appDir, 'dist', 'renderer', 'index.html')).href;
}

export function dataDirFor(env) {
  const xdg = env.XDG_DATA_HOME;
  if (typeof xdg === 'string' && isAbsolute(xdg)) return join(xdg, 'omgui');
  const home = env.HOME;
  if (typeof home === 'string' && isAbsolute(home)) return resolve(home, '.local', 'share', 'omgui');
  const base = typeof env.APPDATA === 'string' && isAbsolute(env.APPDATA)
    ? env.APPDATA
    : typeof env.TMPDIR === 'string' && isAbsolute(env.TMPDIR) ? env.TMPDIR : null;
  if (base) return join(base, 'omgui');
  throw new Error('No absolute isolated data directory is available');
}

export function nativeOutputPaths(env) {
  const dataDir = dataDirFor(env);
  return {
    dataDir,
    nodeKey: join(dataDir, 'node.key'),
    grants: join(dataDir, 'grants.db'),
    peers: join(dataDir, 'node', 'peers.sqlite'),
  };
}

export function buildIsolatedEnvironment(root, options = {}) {
  const { platform = process.platform, source = process.env, display } = options;
  const env = {};
  const copy = keys => {
    for (const key of keys) {
      if (typeof source[key] === 'string' && source[key].length > 0) env[key] = source[key];
    }
  };
  copy(['LANG', 'LC_ALL', 'TZ']);
  if (platform === 'linux') {
    copy(['XAUTHORITY']);
    const selected = display ?? source.DISPLAY;
    if (selected) env.DISPLAY = selected;
  } else if (platform === 'win32') {
    copy([
      'SystemRoot', 'WINDIR', 'ComSpec', 'PATHEXT', 'ProgramFiles', 'ProgramFiles(x86)',
      'CommonProgramFiles', 'CommonProgramFiles(x86)', 'ProgramData', 'ALLUSERSPROFILE', 'PUBLIC',
      'USERNAME', 'USERDOMAIN', 'COMPUTERNAME', 'PROCESSOR_ARCHITECTURE', 'NUMBER_OF_PROCESSORS', 'OS',
    ]);
    if (!env.PATHEXT) env.PATHEXT = '.EXE;.CMD;.BAT;.COM';
    if (!env.SystemRoot && env.WINDIR) env.SystemRoot = env.WINDIR;
  }
  const home = join(root, 'home');
  const tmp = join(root, 'tmp');
  Object.assign(env, {
    HOME: home,
    USERPROFILE: home,
    PATH: join(root, 'bin'),
    TMPDIR: tmp,
    TEMP: tmp,
    TMP: tmp,
    XDG_DATA_HOME: join(root, 'data'),
    XDG_CONFIG_HOME: join(root, 'config'),
    XDG_CACHE_HOME: join(root, 'cache'),
    XDG_RUNTIME_DIR: join(root, 'runtime'),
    APPDATA: join(root, 'config'),
    LOCALAPPDATA: join(root, 'data'),
    OMGUI_NODE_KEY_STORE: 'file',
    HTTP_PROXY: 'http://127.0.0.1:1',
    HTTPS_PROXY: 'http://127.0.0.1:1',
    ALL_PROXY: 'http://127.0.0.1:1',
    NO_PROXY: '',
  });
  if (platform === 'linux') {
    env.DBUS_SESSION_BUS_ADDRESS = `unix:path=${join(root, 'no-session-bus')}`;
    env.DBUS_SYSTEM_BUS_ADDRESS = `unix:path=${join(root, 'no-system-bus')}`;
    env.LP_NUM_THREADS = '1';
  }
  delete env.ELECTRON_RUN_AS_NODE;
  delete env.NODE_OPTIONS;
  return env;
}

export async function createIsolation(parentRoot, options = {}) {
  const { name = 'isolated', platform = process.platform, source = process.env, display } = options;
  const root = join(parentRoot, name);
  const directories = {
    home: join(root, 'home'),
    bin: join(root, 'bin'),
    tmp: join(root, 'tmp'),
    data: join(root, 'data'),
    config: join(root, 'config'),
    cache: join(root, 'cache'),
    runtime: join(root, 'runtime'),
    downloads: join(root, 'downloads'),
    userData: join(root, 'user-data'),
  };
  await Promise.all(Object.values(directories).map(dir => mkdir(dir, { recursive: true, mode: 0o700 })));
  const env = buildIsolatedEnvironment(root, { platform, source, display });
  return { root, env, directories };
}

export async function removeIsolation(root) {
  if (!root) return;
  await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}

export function appendLimited(current, chunk, limit = MAX_CAPTURE_BYTES) {
  const next = current + chunk.toString();
  return next.length > limit ? next.slice(next.length - limit) : next;
}

export function waitForExit(child, timeoutMs) {
  if (child.exitCode !== null || child.signalCode !== null) return Promise.resolve(true);
  return new Promise(resolve => {
    let settled = false;
    const finish = value => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      child.removeListener('close', onClose);
      child.removeListener('exit', onClose);
      resolve(value);
    };
    const onClose = () => finish(true);
    const timer = setTimeout(() => finish(false), timeoutMs);
    child.once('close', onClose);
    child.once('exit', onClose);
  });
}

export function killProcessTree(child) {
  if (!child || !child.pid) return;
  if (process.platform === 'win32') {
    spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
    try {
      child.kill();
    } catch {}
    return;
  }
  try {
    process.kill(-child.pid, 'SIGKILL');
  } catch (error) {
    if (error.code !== 'ESRCH') {
      try {
        child.kill('SIGKILL');
      } catch {}
    }
  }
}

export async function terminateProcessTree(child, timeoutMs = 5_000) {
  if (!child || !child.pid || child.exitCode !== null || child.signalCode !== null) return true;
  if (process.platform === 'win32') {
    killProcessTree(child);
    return waitForExit(child, timeoutMs);
  }
  try {
    process.kill(-child.pid, 'SIGTERM');
  } catch (error) {
    if (error.code !== 'ESRCH') {
      try {
        child.kill('SIGTERM');
      } catch {}
    }
  }
  if (await waitForExit(child, timeoutMs)) return true;
  killProcessTree(child);
  return waitForExit(child, 2_000);
}

export function spawnManaged(command, args, options = {}) {
  const { env, cwd, stdio = ['ignore', 'pipe', 'pipe'] } = options;
  return spawn(command, args, {
    cwd,
    env,
    stdio,
    windowsHide: true,
    detached: process.platform !== 'win32',
  });
}

export async function runProcess(command, args, options = {}) {
  const {
    env, cwd, timeoutMs = DEFAULT_DRIVER_TIMEOUT_MS, name = 'process', maxCaptureBytes = MAX_CAPTURE_BYTES,
  } = options;
  const child = spawnManaged(command, args, { env, cwd });
  let stdout = '';
  let stderr = '';
  child.stdout?.on('data', chunk => { stdout = appendLimited(stdout, chunk, maxCaptureBytes); });
  child.stderr?.on('data', chunk => { stderr = appendLimited(stderr, chunk, maxCaptureBytes); });
  let timedOut = false;
  let spawnError = null;
  let finishClosed;
  const closed = new Promise(resolve => {
    let settled = false;
    finishClosed = (code, signal) => {
      if (settled) return;
      settled = true;
      resolve({ code, signal });
    };
    child.once('close', (code, signal) => finishClosed(code, signal));
    child.once('exit', (code, signal) => finishClosed(code, signal));
  });
  child.once('error', error => {
    spawnError = error;
    finishClosed?.(-1, null);
  });
  const timer = setTimeout(() => {
    timedOut = true;
    killProcessTree(child);
  }, timeoutMs);
  try {
    const { code, signal } = await closed;
    if (spawnError) throw new Error(`${name} could not start: ${spawnError.message}`);
    if (timedOut) throw new Error(`${name} timed out after ${timeoutMs}ms`);
    return { code, signal, stdout, stderr };
  } finally {
    clearTimeout(timer);
    if (child.exitCode === null && child.signalCode === null) {
      killProcessTree(child);
      await waitForExit(child, 2_000).catch(() => {});
    } else if (process.platform !== 'win32' && child.pid) {
      try {
        process.kill(-child.pid, 'SIGKILL');
      } catch {}
    }
  }
}

export function parseLinuxStat(text) {
  const open = text.indexOf('(');
  const close = text.lastIndexOf(')');
  if (open < 0 || close < open) return null;
  const rest = text.slice(close + 1).trim().split(/\s+/);
  if (rest.length < 2) return null;
  const ppid = Number(rest[1]);
  if (!Number.isInteger(ppid)) return null;
  return { ppid, state: rest[0] };
}

export function readLinuxProcess(pid) {
  try {
    const stat = readFileSync(`/proc/${pid}/stat`, 'utf8');
    const parsed = parseLinuxStat(stat);
    if (!parsed) return null;
    const cmdline = readFileSync(`/proc/${pid}/cmdline`, 'utf8').replaceAll('\0', ' ').trim();
    return { pid, ppid: parsed.ppid, cmdline };
  } catch {
    return null;
  }
}

export function descendantRows(rows, rootPid) {
  const byParent = new Map();
  for (const row of rows) {
    if (!byParent.has(row.ppid)) byParent.set(row.ppid, []);
    byParent.get(row.ppid).push(row);
  }
  const seen = new Set([rootPid]);
  const queue = [rootPid];
  const result = [];
  while (queue.length > 0) {
    const parent = queue.shift();
    for (const row of byParent.get(parent) ?? []) {
      if (seen.has(row.pid)) continue;
      seen.add(row.pid);
      result.push(row);
      queue.push(row.pid);
    }
  }
  return result;
}

export function listLinuxDescendants(rootPid) {
  const rows = [];
  for (const entry of readdirSync('/proc')) {
    if (!/^\d+$/.test(entry)) continue;
    const row = readLinuxProcess(Number(entry));
    if (row) rows.push(row);
  }
  return descendantRows(rows, rootPid);
}

function parseWindowsRows(stdout) {
  const text = stdout.trim();
  if (!text) return [];
  const parsed = JSON.parse(text);
  const items = Array.isArray(parsed) ? parsed : [parsed];
  return items.filter(item => item && typeof item === 'object').map(item => ({
    pid: Number(item.ProcessId),
    ppid: Number(item.ParentProcessId),
    cmdline: typeof item.CommandLine === 'string' ? item.CommandLine : '',
  })).filter(row => Number.isInteger(row.pid) && Number.isInteger(row.ppid));
}

export function listWindowsDescendants(rootPid, imageName) {
  const escaped = String(imageName ?? '').replaceAll("'", "''");
  const filter = escaped ? `-Filter "Name = '${escaped}'"` : '';
  const script = `$ErrorActionPreference='Stop'; Get-CimInstance Win32_Process ${filter} | Select-Object ProcessId,ParentProcessId,CommandLine | ConvertTo-Json -Compress`;
  const result = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], {
    encoding: 'utf8',
    timeout: 8_000,
    windowsHide: true,
    maxBuffer: 4 * 1024 * 1024,
  });
  if (result.error || result.status !== 0) return null;
  try {
    return descendantRows(parseWindowsRows(result.stdout), rootPid);
  } catch {
    return null;
  }
}

export function listDescendantProcesses(rootPid, options = {}) {
  const { platform = process.platform, imageName } = options;
  if (platform === 'linux') return listLinuxDescendants(rootPid);
  if (platform === 'win32') return listWindowsDescendants(rootPid, imageName);
  return null;
}

export function readLinuxProcessSandbox(pid) {
  try {
    const status = readFileSync(`/proc/${pid}/status`, 'utf8');
    const seccomp = /^Seccomp:\s*(\d+)$/m.exec(status);
    const noNewPrivs = /^NoNewPrivs:\s*(\d+)$/m.exec(status);
    return {
      seccomp: seccomp ? Number(seccomp[1]) : null,
      noNewPrivs: noNewPrivs ? Number(noNewPrivs[1]) : null,
    };
  } catch {
    return null;
  }
}

export function redactText(value, replacements = []) {
  let text = String(value ?? '');
  const ordered = [...replacements].filter(([needle]) => typeof needle === 'string' && needle.length > 0)
    .sort((a, b) => b[0].length - a[0].length);
  for (const [needle, replacement] of ordered) {
    text = text.split(needle).join(replacement);
    const forward = needle.replaceAll('\\', '/');
    if (forward !== needle) text = text.split(forward).join(replacement);
    const uri = pathToFileURL(needle).href;
    if (uri !== needle) text = text.split(uri).join(replacement);
  }
  return text;
}

export function tailText(text, limit = 4_000) {
  if (typeof text !== 'string' || text.length <= limit) return text ?? '';
  return text.slice(text.length - limit);
}

export function findXvfb() {
  const candidates = [process.env.OMGUI_XVFB, '/usr/bin/Xvfb', '/usr/local/bin/Xvfb'].filter(Boolean);
  for (const candidate of candidates) if (existsSync(candidate)) return candidate;
  const found = spawnSync('which', ['Xvfb'], { encoding: 'utf8' });
  const path = found.status === 0 ? found.stdout.trim() : '';
  return path || null;
}

export async function ensureDisplay(options = {}) {
  const { platform = process.platform, source = process.env } = options;
  if (platform !== 'linux') return { display: undefined, started: false, stop: async () => {} };
  if (source.DISPLAY) return { display: source.DISPLAY, started: false, stop: async () => {} };
  const xvfb = findXvfb();
  if (!xvfb) throw new Error('Linux packaged security checks require Xvfb; install Xvfb or set DISPLAY');
  let lastError = null;
  for (let attempt = 0; attempt < 8; attempt += 1) {
    const number = 90 + Math.floor(Math.random() * 100);
    const socket = `/tmp/.X11-unix/X${number}`;
    const lock = `/tmp/.X${number}-lock`;
    if (existsSync(socket) || existsSync(lock)) continue;
    const child = spawn(xvfb, [`:${number}`, '-screen', '0', '1280x900x24', '-nolisten', 'tcp', '-ac'], {
      stdio: 'ignore',
      windowsHide: true,
    });
    let exited = false;
    child.once('exit', () => { exited = true; });
    let ready = false;
    for (let step = 0; step < 50; step += 1) {
      if (exited) break;
      if (existsSync(socket)) {
        ready = true;
        break;
      }
      await delay(100);
    }
    if (ready) {
      return {
        display: `:${number}`,
        started: true,
        stop: async () => {
          if (child.exitCode !== null || child.signalCode !== null) return;
          try {
            child.kill('SIGTERM');
          } catch {}
          if (!(await waitForExit(child, 2_000))) {
            try {
              child.kill('SIGKILL');
            } catch {}
            await waitForExit(child, 1_000);
          }
        },
      };
    }
    try {
      child.kill('SIGKILL');
    } catch {}
    lastError = new Error(`Xvfb failed to start on display :${number}`);
  }
  throw lastError ?? new Error('Could not allocate an Xvfb display');
}

export async function createTemporaryRoot(prefix = 'omgui-packaged-security-') {
  return mkdtemp(join(tmpdir(), prefix));
}

export function resolveDriverElectron(desktopDir) {
  const packageJson = join(desktopDir, 'package.json');
  const require = createRequire(packageJson);
  let electronPackage;
  try {
    electronPackage = dirname(require.resolve('electron'));
  } catch {
    throw new Error('Electron is not installed; run npm ci in desktop');
  }
  const pathFile = join(electronPackage, 'path.txt');
  if (!existsSync(pathFile)) throw new Error('Electron runtime metadata is missing; run npm ci in desktop');
  const executable = readFileSync(pathFile, 'utf8').trim();
  const dist = process.env.ELECTRON_OVERRIDE_DIST_PATH || join(electronPackage, 'dist');
  const electron = join(dist, executable);
  if (!existsSync(electron)) throw new Error('Electron runtime is missing; run npm ci in desktop');
  return electron;
}

export function parseDriverResult(file) {
  if (!existsSync(file)) return null;
  try {
    const value = JSON.parse(readFileSync(file, 'utf8'));
    return value && typeof value === 'object' ? value : null;
  } catch {
    return null;
  }
}

export function validateDriverResult(result) {
  if (!result || !Array.isArray(result.checks)) throw new Error('Electron driver did not return a check report');
  const byName = new Map(result.checks.map(check => [check?.check, check]));
  const missing = REQUIRED_DRIVER_CHECKS.filter(name => !byName.has(name));
  const failed = result.checks.filter(check => check?.status !== 'passed');
  if (result.ok !== true) {
    const failure = failed[0];
    throw new Error(failure?.message || result.error || 'Electron driver failed');
  }
  if (missing.length > 0) throw new Error(`Electron driver skipped checks: ${missing.join(', ')}`);
  if (failed.length > 0) throw new Error(failed[0].message || 'Electron driver failed');
  return result.checks;
}
