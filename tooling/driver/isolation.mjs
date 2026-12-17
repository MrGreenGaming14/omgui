import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {mkdir, mkdtemp, readFile, realpath, rm, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {dirname, join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

export const desktop = dirname(fileURLToPath(new URL('../../desktop/package.json', import.meta.url)));
export const script = fileURLToPath(new URL('./window.mjs', import.meta.url));
export const require = createRequire(join(desktop, 'package.json'));
export const addon = () => require(join(desktop, 'native', 'omgui_app.node'));
export const renderer = new URL('../../desktop/dist/renderer/index.html', import.meta.url);
export const appData = (env = process.env) => join(env.XDG_DATA_HOME, 'omgui');

export async function childRun(name, executable, args, env, timeout, {processGroup = false} = {}) {
  if (process.platform === 'win32') processGroup = false;
  const child = spawn(executable, args, {cwd: desktop, env, stdio: 'inherit', detached: processGroup});
  const stop = () => {
    if (!processGroup) return child.kill('SIGKILL');
    if (!child.pid) return;
    try {
      process.kill(-child.pid, 'SIGKILL');
    } catch (error) {
      if (error.code !== 'ESRCH') throw error;
    }
  };
  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    stop();
  }, timeout);
  try {
    const [code, signal] = await once(child, 'close');
    assert.ok(!timedOut, `${name} timed out`);
    assert.equal(code, 0, `${name} failed (${signal ?? `exit ${code}`})`);
  } finally {
    clearTimeout(timer);
    if (processGroup) stop();
  }
}

export const shellQuote = text => `'${text.replaceAll("'", "'\\''")}'`;

export async function installFixture(env, name, path) {
  if (path instanceof URL) path = fileURLToPath(path);
  if (process.platform === 'win32') {
    await writeFile(join(env.PATH, name + '.cmd'), `@"${process.execPath}" "${path}" %*\r\n`);
  } else {
    await writeFile(join(env.PATH, name), `#!/bin/sh\nexec ${shellQuote(process.execPath)} ${shellQuote(path)} "$@"\n`, {mode: 0o700});
  }
}

export const isolationPlatforms = ['linux', 'win32'];

export async function isolate() {
  const windows = process.platform === 'win32';
  assert.ok(isolationPlatforms.includes(process.platform), 'Use Windows or Linux with a display or Xvfb');
  const electronPackage = dirname(require.resolve('electron'));
  const executable = (await readFile(join(electronPackage, 'path.txt'), 'utf8')).trim();
  const temporary = await mkdtemp(join(tmpdir(), 'omgui-dev-'));
  try {
    const root = await realpath(temporary);
    const env = {
      OMGUI_SMOKE_ROOT: root,
      PATH: join(root, 'bin'),
      HOME: join(root, 'home'),
      TMPDIR: join(root, 'tmp'),
      XDG_DATA_HOME: join(root, 'data'),
      XDG_CONFIG_HOME: join(root, 'config'),
      XDG_CACHE_HOME: join(root, 'cache'),
      OMGUI_NO_SYSTEM_NOTIFICATIONS: '1',
      LP_NUM_THREADS: '1',
      XDG_RUNTIME_DIR: join(root, 'runtime'),
      HTTPS_PROXY: 'http://127.0.0.1:1',
      HTTP_PROXY: 'http://127.0.0.1:1',
      OMGUI_NODE_KEY_STORE: 'file',
      DBUS_SESSION_BUS_ADDRESS: `unix:path=${join(root, 'no-session-bus')}`,
      DBUS_SYSTEM_BUS_ADDRESS: `unix:path=${join(root, 'no-system-bus')}`,
      DOCKER_HOST: `unix://${join(root, 'no-docker.sock')}`,
    };
    if (windows) Object.assign(env, {
      SystemRoot: process.env.SystemRoot, ComSpec: process.env.ComSpec, PATHEXT: '.EXE;.CMD',
      USERPROFILE: env.HOME, APPDATA: env.XDG_CONFIG_HOME, LOCALAPPDATA: env.XDG_DATA_HOME,
      TEMP: env.TMPDIR, TMP: env.TMPDIR, PI_CODING_AGENT_DIR: join(root, 'omp-agent'),
    });
    for (const key of ['DISPLAY', 'XAUTHORITY', 'LANG', 'LC_ALL']) {
      if (process.env[key]) env[key] = process.env[key];
    }
    if (process.env.OMGUI_SCREENSHOT) env.OMGUI_SCREENSHOT = resolve(process.env.OMGUI_SCREENSHOT);
    await Promise.all(['bin', 'home', 'tmp', 'data', 'config', 'cache', 'runtime', 'electron', 'orchard', 'station']
      .map(name => mkdir(join(root, name), {mode: 0o700})));
    const electron = join(process.env.ELECTRON_OVERRIDE_DIST_PATH || join(electronPackage, 'dist'), executable);
    return {root, env, electron};
  } catch (error) {
    await rm(temporary, {recursive: true, force: true});
    throw error;
  }
}
