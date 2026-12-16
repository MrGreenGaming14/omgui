import {spawn} from 'node:child_process';
import {createHash, randomUUID} from 'node:crypto';
import {once} from 'node:events';
import {constants} from 'node:fs';
import {access, copyFile, lstat, mkdir, open, readFile, realpath, rename, rm, unlink, writeFile} from 'node:fs/promises';
import {basename, isAbsolute, join, resolve} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';
import {appData, desktop, installFixture, isolate, renderer, require} from './isolation.mjs';
import {bind, markerPath, processStart, request} from './interactive-ipc.mjs';

export const commands = {
  launch: 'launch',
  session: 'session new [project] | session start | session list | session select <name>',
  project: 'project open [orchard|station] | project list | project select <name>',
  composer: 'composer type <text>',
  press: 'press <key-or-chord>',
  keys: 'keys [<key-or-chord> ...]',
  click: 'click <accessible-name> [role]',
  snapshot: 'snapshot',
  inspect: 'inspect focus|windows|text|input',
  screenshot: 'screenshot [file.png]',
  send: 'send <text>',
  'wait-settle': 'wait-settle [timeout-ms]',
  trace: 'trace start | trace stop [file.pftrace]',
  profile: 'profile [file.cpuprofile] [duration-ms]',
  console: 'console [count]',
  cleanup: 'cleanup',
  status: 'status',
  doctor: 'doctor',
};

const entry = fileURLToPath(new URL('./interactive.mjs', import.meta.url));
const fixture = fileURLToPath(new URL('./fixtures/codex.mjs', import.meta.url));
const builtMain = join(desktop, 'dist', 'main.cjs');
const addon = join(desktop, 'native', 'omgui_app.node');
const startupTimeout = 20_000;
const disconnected = error => error.code === 'ECONNREFUSED' || error.code === 'ENOENT';

async function usable(path, mode = constants.R_OK) {
  try {
    await access(path, mode);
    return true;
  } catch {
    return false;
  }
}

async function doctor() {
  let electron;
  let electronError;
  try {
    electron = require('electron');
    if (!await usable(electron, constants.X_OK)) electronError = 'Electron is not executable. Run npm ci in desktop.';
  } catch (error) {
    electronError = `Run npm ci in desktop: ${error.message}`;
  }
  const checks = [
    {name: 'platform', ok: process.platform === 'linux', remedy: 'Use Linux with an X11 display or Xvfb.'},
    {name: 'display', ok: Boolean(process.env.DISPLAY), remedy: 'Run all interactive commands in the same Xvfb session or set DISPLAY and XAUTHORITY.'},
    {name: 'electron', ok: !electronError, path: electron, remedy: electronError},
    {name: 'desktop build', ok: await usable(builtMain) && await usable(renderer), remedy: 'Run npm run build in desktop.'},
    {name: 'native addon', ok: await usable(addon), remedy: 'Run npm run build:native in desktop.'},
  ];
  return {ready: checks.every(check => check.ok), checks};
}

async function scope(root, instance) {
  const uid = process.getuid();
  const key = createHash('sha256').update(JSON.stringify([await realpath(root), instance])).digest('hex').slice(0, 32);
  const directory = `/tmp/omgui-dev-${uid}`;
  const address = `\0omgui-dev.${uid}.${key}`;
  return {instance, uid, directory, address, state: join(directory, `${key}.json`)};
}

async function trustedDirectory(ctx, create) {
  if (create) await mkdir(ctx.directory, {mode: 0o700}).catch(error => {
    if (error.code !== 'EEXIST') throw error;
  });
  const stat = await lstat(ctx.directory).catch(error => {
    if (error.code !== 'ENOENT') throw error;
  });
  if (!stat) return false;
  if (!stat.isDirectory() || stat.uid !== ctx.uid || (stat.mode & 0o077)) {
    throw new Error(`Refusing to use unowned or non-private driver state directory ${ctx.directory}.`);
  }
  return true;
}

async function lock(ctx) {
  const deadline = performance.now() + 5_000;
  for (;;) {
    try {
      return await bind(`${ctx.address}.lock`);
    } catch (error) {
      if (error.code !== 'EADDRINUSE') throw error;
      if (performance.now() >= deadline) throw new Error(`Another interactive command is still running for ${ctx.instance}. Retry when it finishes.`);
      await delay(50);
    }
  }
}

async function savedState(ctx) {
  if (!await trustedDirectory(ctx, false)) return null;
  let state;
  try {
    state = JSON.parse(await readFile(ctx.state, 'utf8'));
  } catch (error) {
    if (error.code === 'ENOENT') return null;
    throw new Error(`Cannot read interactive instance state at ${ctx.state}: ${error.message}`);
  }
  if (!state || !/^[0-9a-f-]{36}$/.test(state.token) || typeof state.root !== 'string' ||
      !isAbsolute(state.root) || !/^omgui-dev-[a-z0-9]{6}$/i.test(basename(state.root)) || !Number.isInteger(state.inode) ||
      (state.pid !== undefined && (!Number.isInteger(state.pid) || state.pid <= 1 || !/^\d+$/.test(state.started)))) {
    throw new Error(`Invalid interactive instance state at ${ctx.state}; refusing to use it.`);
  }
  return state;
}

async function writeState(ctx, state) {
  const next = `${ctx.state}.${state.token}.tmp`;
  await writeFile(next, JSON.stringify(state), {mode: 0o600, flag: 'wx'});
  try {
    await rename(next, ctx.state);
  } finally {
    await rm(next, {force: true});
  }
}

async function ownedRoot(ctx, state) {
  const stat = await lstat(state.root).catch(error => {
    if (error.code !== 'ENOENT') throw error;
  });
  if (!stat) return false;
  if (!stat.isDirectory() || stat.uid !== ctx.uid || (stat.mode & 0o077) || stat.ino !== state.inode ||
      await realpath(state.root) !== state.root || await readFile(markerPath(state.root), 'utf8').catch(() => null) !== state.token) {
    throw new Error(`Refusing to use or delete a folder not owned by this driver instance: ${state.root}`);
  }
  return true;
}

const live = async state => typeof state.started === 'string' && await processStart(state.pid) === state.started;

async function logTail(state) {
  const file = await open(join(state.root, 'electron.log'), 'r').catch(error => {
    if (error.code !== 'ENOENT') throw error;
  });
  if (!file) return '';
  try {
    const {size} = await file.stat();
    const tail = Buffer.alloc(Math.min(size, 4096));
    const {bytesRead} = await file.read(tail, 0, tail.length, size - tail.length);
    return tail.toString('utf8', 0, bytesRead).trim();
  } finally {
    await file.close();
  }
}

async function stateStatus(ctx, state) {
  if (!state) return {instance: ctx.instance, status: 'stopped'};
  const details = {instance: ctx.instance, pid: state.pid, root: state.root, log: join(state.root, 'electron.log')};
  if (!await live(state)) return {...details, status: 'stale'};
  try {
    return {...details, ...await request(ctx.address, state.token, ['status'], 1_000)};
  } catch (error) {
    return {...details, status: 'unresponsive', error: error.message};
  }
}

async function discard(ctx, state) {
  if (await ownedRoot(ctx, state)) await rm(state.root, {recursive: true});
  await unlink(ctx.state);
}

async function waitForExit(state, timeout) {
  const deadline = performance.now() + timeout;
  while (await live(state)) {
    if (performance.now() >= deadline) return false;
    await delay(50);
  }
  return true;
}

async function launch(ctx, previous) {
  if (previous && await live(previous)) {
    const status = await stateStatus(ctx, previous);
    if (status.status === 'ready') return {...status, reused: true};
    throw new Error(`Instance ${ctx.instance} is ${status.status}. See ${status.log}; use cleanup before relaunching.`);
  }
  const diagnosis = await doctor();
  if (!diagnosis.ready) throw new Error(diagnosis.checks.filter(check => !check.ok).map(check => check.remedy).join('\n'));
  if (previous) await discard(ctx, previous);
  await trustedDirectory(ctx, true);
  const {root, env, electron} = await isolate();
  delete env.OMGUI_SCREENSHOT;
  const token = randomUUID();
  const state = {root, token};
  let child;
  let recorded = false;
  try {
    state.inode = (await lstat(root)).ino;
    await writeFile(markerPath(root), token, {mode: 0o600, flag: 'wx'});
    await writeState(ctx, state);
    recorded = true;
    const data = appData(env);
    await mkdir(data, {recursive: true, mode: 0o700});
    await Promise.all([
      installFixture(env, 'codex', fixture),
      writeFile(join(data, 'config.toml'), 'version = 1\n[harness]\ndefault = "codex"\n[network.discovery]\nmdns = false\ntailscale = false\n[interop]\nenabled = false\n'),
      ...['artifacts', 'orchard', 'station', 'standalone'].map(name => mkdir(join(root, name), {recursive: true, mode: 0o700})),
    ]);
    const log = await open(join(root, 'electron.log'), 'ax', 0o600);
    try {
      const switches = ['--disable-background-networking'];
      if (process.env.OMGUI_SMOKE_NO_SANDBOX === '1') switches.push('--no-sandbox');
      child = spawn(electron, [...switches, entry], {
        cwd: desktop, detached: true, stdio: ['ignore', log.fd, log.fd],
        env: {...env, OMGUI_INTERACTIVE: '1', OMGUI_INTERACTIVE_SOCKET: ctx.address.slice(1),
          OMGUI_INTERACTIVE_STATE: ctx.state, OMGUI_INTERACTIVE_TOKEN: token},
      });
      await once(child, 'spawn');
      child.unref();
    } finally {
      await log.close();
    }
    state.pid = child.pid;
    state.started = await processStart(state.pid);
    if (!state.started) throw new Error('Electron exited before starting the driver.');
    await writeState(ctx, state);
    const deadline = performance.now() + startupTimeout;
    while (await live(state)) {
      const status = await request(ctx.address, token, ['status'], 1_000).catch(error => {
        if (!disconnected(error) && error.code !== 'ETIMEDOUT') throw error;
      });
      if (status?.status === 'ready') return {instance: ctx.instance, ...status, pid: state.pid, root, log: join(root, 'electron.log'), reused: false};
      if (status?.status === 'failed') throw new Error(status.error);
      if (performance.now() >= deadline) throw new Error('Renderer did not become ready. Check DISPLAY and XAUTHORITY.');
      await delay(75);
    }
    throw new Error('Electron exited before the renderer was ready.');
  } catch (error) {
    if (child?.pid && child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    if (await waitForExit(state, 3_000)) {
      const tail = await logTail(state);
      if (recorded) await discard(ctx, state);
      else await rm(root, {recursive: true});
      throw new Error(`Could not launch interactive Electron: ${error.message}${tail ? `\n${tail}` : ''}`);
    }
    throw new Error(`Could not launch or stop interactive Electron: ${error.message}. See ${join(root, 'electron.log')}.`);
  }
}

async function cleanup(ctx, state, dryRun) {
  if (!state) return {instance: ctx.instance, status: 'stopped', dryRun};
  const running = await live(state);
  const exists = await ownedRoot(ctx, state);
  if (dryRun) return {instance: ctx.instance, status: 'planned', stop: running ? state.pid : null, remove: [...(exists ? [state.root] : []), ctx.state]};
  if (running) {
    try {
      await request(ctx.address, state.token, ['cleanup'], 2_000);
    } catch (error) {
      if (await live(state)) throw new Error(`Could not reach owned Electron PID ${state.pid} to stop it: ${error.message}. Close that isolated Electron window and retry cleanup.`);
    }
    if (!await waitForExit(state, 7_000)) throw new Error(`Electron PID ${state.pid} has not exited. Close the isolated window and retry cleanup.`);
  }
  await discard(ctx, state);
  return {instance: ctx.instance, status: 'stopped', removed: exists ? state.root : null};
}

function usage(name) {
  return new Error(`Usage: ${commands[name]}`);
}

function argumentsFor(args) {
  const [name, sub, third, ...rest] = args;
  const count = args.length;
  switch (name) {
    case 'session':
      if (!(sub === 'new' && (count === 2 || count === 3) || ['start', 'list'].includes(sub) && count === 2 || sub === 'select' && count === 3)) throw usage(name);
      break;
    case 'project':
      if (!(sub === 'open' && (count === 2 || count === 3 && ['orchard', 'station'].includes(third)) || sub === 'select' && count === 3 || sub === 'list' && count === 2)) throw usage(name);
      break;
    case 'composer':
      if (sub !== 'type' || count < 3 || !args.slice(2).join(' ')) throw usage(name);
      return {args: [name, sub, args.slice(2).join(' ')]};
    case 'send':
      if (!args.slice(1).join(' ').trim()) throw usage(name);
      return {args: [name, args.slice(1).join(' ')]};
    case 'press':
      if (count !== 2) throw usage(name);
      break;
    case 'keys':
      if (count > 51) throw new Error('Send at most 50 key chords per command.');
      break;
    case 'click':
      if (!sub?.trim() || count > 3) throw usage(name);
      break;
    case 'inspect':
      if (!['focus', 'windows', 'text', 'input'].includes(sub) || count !== 2) throw usage(name);
      break;
    case 'screenshot':
      if (count > 2) throw usage(name);
      return {args: [name], destination: sub ?? process.env.OMGUI_SCREENSHOT};
    case 'profile':
      if (count > 3 || third !== undefined && (!/^\d+$/.test(third) || +third < 100 || +third > 10_000)) throw usage(name);
      return {args: third === undefined ? [name] : [name, third], destination: sub};
    case 'trace':
      if (sub === 'start' && count === 2) break;
      if (sub !== 'stop' || rest.length) throw usage(name);
      return {args: [name, sub], destination: third};
    case 'wait-settle':
    case 'console':
      if (count > 2 || sub !== undefined && (!/^\d+$/.test(sub) || +sub < 1 || +sub > (name === 'console' ? 200 : 20_000))) throw usage(name);
      break;
    default:
      if (count !== 1) throw usage(name);
  }
  return {args};
}

export async function control(root, args, options = {}) {
  if (!args.length) return {commands};
  const [name] = args;
  if (!Object.hasOwn(commands, name)) throw new Error(`Unknown interactive command ${JSON.stringify(name)}. See --help.`);
  const parsed = argumentsFor(args);
  if (options.dryRun && name !== 'cleanup') throw new Error('--dry-run is only supported for cleanup.');
  if (name === 'doctor') return doctor();
  if (process.platform !== 'linux') throw new Error('Interactive Electron control requires Linux. Use doctor for requirements.');
  const instance = options.instance ?? 'default';
  if (typeof instance !== 'string' || !/^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$/.test(instance)) {
    throw new Error('Instance must be 1–64 letters, digits, dots, underscores, or hyphens and start with a letter or digit.');
  }
  const ctx = await scope(root, instance);
  if (name === 'status') return stateStatus(ctx, await savedState(ctx));
  const mutex = await lock(ctx);
  try {
    const state = await savedState(ctx);
    if (name === 'launch') return await launch(ctx, state);
    if (name === 'cleanup') return await cleanup(ctx, state, Boolean(options.dryRun));
    if (!state || !await live(state)) throw new Error(`Instance ${instance} is not running. Run launch first.`);
    if (!await ownedRoot(ctx, state)) throw new Error(`Interactive instance ${instance} has lost its isolated directory.`);
    const destination = parsed.destination === undefined ? undefined : resolve(parsed.destination);
    if (destination && await lstat(destination).catch(error => { if (error.code !== 'ENOENT') throw error; })) {
      throw new Error(`Refusing to overwrite ${destination}. Choose a new artifact path.`);
    }
    const result = await request(ctx.address, state.token, parsed.args).catch(error => {
      if (disconnected(error)) throw new Error(`Cannot reach instance ${instance}. Check status and ${join(state.root, 'electron.log')}.`);
      throw error;
    });
    if (!destination) return result;
    if (typeof result?.path !== 'string' || result.path !== join(state.root, 'artifacts', basename(result.path))) throw new Error('Invalid artifact path from interactive driver.');
    try {
      await copyFile(result.path, destination, constants.COPYFILE_EXCL);
    } catch (error) {
      throw new Error(`Cannot save artifact to ${destination}: ${error.message}. Original: ${result.path}`);
    }
    if (result.path !== destination) await unlink(result.path);
    return {...result, path: destination};
  } finally {
    mutex.close();
  }
}
