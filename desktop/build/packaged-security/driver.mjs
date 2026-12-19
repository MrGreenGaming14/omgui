import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdir, readdir, writeFile } from 'node:fs/promises';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';

const supportDir = dirname(fileURLToPath(import.meta.url));
const root = process.env.OMGUI_SECURITY_ROOT;
const appMain = process.env.OMGUI_SECURITY_APP_MAIN;
const expectedURL = process.env.OMGUI_SECURITY_EXPECTED_URL;
const resultFile = process.env.OMGUI_SECURITY_RESULT;
const probePreload = process.env.OMGUI_SECURITY_PROBE_PRELOAD || join(supportDir, 'probe-preload.cjs');

if (!root || !appMain || !expectedURL || !resultFile) {
  console.error('Launch the packaged security driver through packaged-security.mjs.');
  process.exit(2);
}

const require = createRequire(import.meta.url);
const { app, BrowserWindow, ipcMain } = require('electron');

app.disableHardwareAcceleration();
app.commandLine.appendSwitch('use-fake-device-for-media-stream');
const profile = join(root, 'user-data');
app.setPath('userData', profile);
app.setPath('sessionData', profile);
if (process.platform === 'win32') app.commandLine.appendSwitch('disable-features', 'CalculateNativeWinOcclusion');

const results = [];
let currentCheck = 'driver.startup';
let resultWritten = false;
let mainWindow;

function errorMessage(error) {
  return error && typeof error.message === 'string' ? error.message : String(error);
}

function writeResult(payload) {
  if (resultWritten) return;
  resultWritten = true;
  writeFileSync(resultFile, JSON.stringify(payload));
}

process.on('exit', () => {
  if (!resultWritten) {
    writeResult({ ok: false, checks: results, error: 'Electron exited before security probes completed' });
  }
});

async function waitFor(probe, timeoutMs, message) {
  const deadline = Date.now() + timeoutMs;
  let lastError;
  while (Date.now() < deadline) {
    try {
      const value = await probe();
      if (value) return value;
    } catch (error) {
      lastError = error;
    }
    await delay(50);
  }
  throw new Error(lastError ? `${message}: ${errorMessage(lastError)}` : message);
}

async function check(name, run) {
  currentCheck = name;
  try {
    await run();
    results.push({ check: name, status: 'passed' });
  } catch (error) {
    results.push({ check: name, status: 'failed', message: errorMessage(error) });
    throw error;
  }
}

let probeWindow;
app.once('ready', () => {
  probeWindow = new BrowserWindow({
    show: false,
    webPreferences: {
      preload: probePreload,
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
      nodeIntegrationInSubFrames: true,
      webSecurity: true,
      webviewTag: false,
      devTools: false,
    },
  });
  app.once('browser-window-created', (_event, window) => { mainWindow = window; });
});

async function assertDevToolsDisabled(contents) {
  let opened = false;
  contents.once('devtools-opened', () => { opened = true; });
  contents.openDevTools({mode: 'detach', activate: false});
  await delay(250);
  assert.equal(opened || contents.isDevToolsOpened(), false, 'DevTools opened');
}

async function assertBlockedLoad(contents, target) {
  await assert.rejects(contents.loadURL(target), /ERR_BLOCKED_BY_CLIENT|ERR_ABORTED/);
  await waitFor(() => !contents.isLoading(), 5_000, 'Blocked navigation did not finish');
  const frame = await contents.executeJavaScript(`({url: document.documentURI, bridge: typeof window.omgui})`);
  if (frame.url !== expectedURL && frame.url !== 'about:blank') {
    assert.match(frame.url, /^chrome-error:\/\//, 'Unexpected document after blocked load');
    assert.equal(frame.bridge, 'undefined', 'Error document received the privileged bridge');
  }
}

async function main() {
  require(appMain);
  await waitFor(() => mainWindow, 20_000, 'The packaged main process did not create a window');
  const contents = mainWindow.webContents;
  await waitFor(async () => {
    if (mainWindow.isDestroyed() || contents.isDestroyed()) return null;
    if (contents.getURL() !== expectedURL || contents.isLoading()) return null;
    const state = await contents.executeJavaScript(`({
      ready: document.readyState,
      bridge: typeof window.omgui,
      root: document.getElementById('root')?.childElementCount ?? 0
    })`).catch(() => null);
    return state && state.ready === 'complete' && state.bridge === 'object' && state.root > 0 ? state : null;
  }, 20_000, 'The packaged renderer did not become ready');

  let probeButtonCounter = 0;

  async function clickProbeButton(handler) {
    probeButtonCounter += 1;
    const id = `omgui-security-probe-${probeButtonCounter}`;
    mainWindow.show();
    mainWindow.focus();
    contents.focus();
    const point = await contents.executeJavaScript(`(() => {
      const previous = document.getElementById('omgui-security-probe');
      if (previous) previous.remove();
      const button = document.createElement('button');
      button.id = 'omgui-security-probe';
      button.textContent = 'probe';
      button.style.cssText = 'position:fixed;left:8px;top:8px;width:32px;height:32px;z-index:2147483647;opacity:0.01';
      window.__omguiSecurityProbe = { done: false, result: null };
      button.addEventListener('click', () => {
        try {
          ${handler}
        } catch (error) {
          window.__omguiSecurityProbe = { done: true, result: { error: error && error.message ? error.message : String(error) } };
        }
      });
      document.documentElement.append(button);
      const rect = button.getBoundingClientRect();
      return { x: Math.round(rect.left + rect.width / 2), y: Math.round(rect.top + rect.height / 2) };
    })()`);
    contents.sendInputEvent({ type: 'mouseDown', x: point.x, y: point.y, button: 'left', clickCount: 1 });
    contents.sendInputEvent({ type: 'mouseUp', x: point.x, y: point.y, button: 'left', clickCount: 1 });
    const result = await waitFor(
      () => contents.executeJavaScript(`window.__omguiSecurityProbe && window.__omguiSecurityProbe.done ? window.__omguiSecurityProbe.result : null`),
      5_000,
      `Probe button ${id} did not run`,
    );
    await contents.executeJavaScript(`document.getElementById('omgui-security-probe')?.remove()`).catch(() => {});
    return result;
  }

  await check('sandbox-isolation', async () => {
    const prefs = contents.getLastWebPreferences();
    const expected = {
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
      webSecurity: true,
      webviewTag: false,
    };
    for (const [key, value] of Object.entries(expected)) {
      assert.equal(prefs[key], value, `webPreferences.${key} must be ${value}`);
    }
    await assertDevToolsDisabled(contents);
    assert.equal(contents.session.isSpellCheckerEnabled(), false, 'Spell checker is enabled');
    assert.deepEqual(contents.session.getPreloadScripts(), [], 'Unexpected session-wide preload');
    assert.equal(prefs.nodeIntegrationInSubFrames, false);
    assert.equal(prefs.nodeIntegrationInWorker, false);
    assert.equal(prefs.allowRunningInsecureContent, false);
    const probe = await contents.executeJavaScript(`({
      url: location.href,
      ready: document.readyState,
      bridge: typeof window.omgui,
      require: typeof window.require,
      process: typeof window.process,
      module: typeof window.module,
      exports: typeof window.exports,
      Buffer: typeof window.Buffer,
      rootChildren: document.getElementById('root')?.childElementCount ?? 0
    })`);
    assert.equal(probe.url, expectedURL);
    assert.equal(probe.ready, 'complete');
    assert.equal(probe.bridge, 'object');
    for (const name of ['require', 'process', 'module', 'exports', 'Buffer']) {
      assert.equal(probe[name], 'undefined', `${name} leaked into the renderer`);
    }
    assert.ok(probe.rootChildren > 0, 'Renderer did not render the workspace');
    if (process.platform === 'linux') {
      const pid = contents.getOSProcessId();
      assert.ok(Number.isInteger(pid) && pid > 0, 'Renderer process is unavailable');
      const cmdline = readFileSync(`/proc/${pid}/cmdline`, 'utf8').split('\0').filter(Boolean);
      const args = cmdline.join(' ');
      assert.match(args, /(?:^|\s)--type=renderer(?:\s|$)/, 'Renderer process is not a renderer');
      assert.doesNotMatch(args, /(?:^|\s)--no-sandbox(?:\s|=|$)/, 'Renderer was launched with --no-sandbox');
      const status = readFileSync(`/proc/${pid}/status`, 'utf8');
      assert.match(status, /^Seccomp:\s*2$/m, 'Renderer is not seccomp sandboxed');
    }
  });

  await check('ipc-bridge', async () => {
    const shape = await contents.executeJavaScript(`({
      listSessions: typeof window.omgui.listSessions,
      authorizeTileWindow: typeof window.omgui.authorizeTileWindow,
      webAccessState: typeof window.omgui.webAccess?.state,
      watchSessionChanges: typeof window.omgui.watchSessionChanges,
      onNotesCloseRequested: typeof window.omgui.onNotesCloseRequested,
      hidden: ['notesCloseReady', 'sessionChangesSnapshot', 'detachedGesture', 'toggleFastRefresh', 'fastRefresh'].filter(name => name in window.omgui),
      nodeGlobals: ['require', 'process', 'module', 'exports', 'Buffer'].filter(name => typeof window[name] !== 'undefined')
    })`);
    assert.equal(shape.listSessions, 'function');
    assert.equal(shape.authorizeTileWindow, 'function');
    assert.equal(shape.webAccessState, 'function');
    assert.equal(shape.watchSessionChanges, 'function');
    assert.equal(shape.onNotesCloseRequested, 'function');
    assert.deepEqual(shape.hidden, []);
    assert.deepEqual(shape.nodeGlobals, []);
    const validation = await contents.executeJavaScript(`(async () => {
      try {
        await window.omgui.listSessions('/tmp/other-profile');
        return 'accepted';
      } catch (error) {
        return error.message;
      }
    })()`);
    assert.match(validation, /expects 0 arguments/);
    const sessions = await contents.executeJavaScript('window.omgui.listSessions()');
    assert.ok(Array.isArray(sessions), 'Privileged IPC did not return a session list');
    const layout = await contents.executeJavaScript('window.omgui.loadLayout()');
    assert.ok(layout === null || typeof layout === 'object', 'Privileged IPC did not return a layout');
    const frame = await contents.executeJavaScript(`(() => {
      const element = document.createElement('iframe');
      element.src = 'about:blank';
      document.body.append(element);
      try {
        const frameWindow = element.contentWindow;
        const result = { hasWindow: !!frameWindow };
        if (frameWindow) {
          result.bridge = typeof frameWindow.omgui;
          result.require = typeof frameWindow.require;
          result.process = typeof frameWindow.process;
        }
        return result;
      } catch {
        return { hasWindow: false };
      } finally {
        element.remove();
      }
    })()`);
    if (frame.hasWindow) {
      assert.notEqual(frame.bridge, 'object');
      assert.equal(frame.require, 'undefined');
      assert.equal(frame.process, 'undefined');
    }
    const probeResults = [];
    const onProbe = (_event, result) => { probeResults.push(result); };
    ipcMain.on('packaged-security:probe', onProbe);
    const unclassified = new BrowserWindow({show: false, webPreferences: {session: contents.session}});
    await waitFor(() => unclassified.isDestroyed(), 2_000,
      `Unclassified window was retained (ipc-bridge probe, url=${JSON.stringify(unclassified.webContents.getURL())}, title=${JSON.stringify(unclassified.getTitle())})`);
    try {
      await writeFile(join(root, 'probe.html'), '<!doctype html><iframe src="./probe-frame.html"></iframe>');
      await writeFile(join(root, 'probe-frame.html'), '<!doctype html><title>probe</title>');
      await probeWindow.loadFile(join(root, 'probe.html'));
      await waitFor(() => probeResults.length >= 2 ? probeResults : null, 5_000, 'Unauthorized IPC probes did not report');
      const mainResult = probeResults.find(result => result.frame === 'main');
      const subResult = probeResults.find(result => result.frame === 'sub');
      assert.ok(mainResult && subResult, 'Probe preload did not run in both frames');
      for (const result of [mainResult, subResult]) {
        assert.equal(result.ok, false, `Unauthorized ${result.frame} frame reached privileged IPC`);
        assert.match(String(result.message), /Unauthorized desktop IPC sender/);
      }
    } finally {
      ipcMain.removeListener('packaged-security:probe', onProbe);
      if (!probeWindow.isDestroyed()) probeWindow.destroy();
    }
  });

  await check('permissions', async () => {
    for (const name of ['notifications', 'geolocation', 'microphone', 'camera', 'clipboard-read']) {
      const state = await contents.executeJavaScript(`navigator.permissions.query({name: '${name}'}).then(p => p.state)`);
      assert.equal(state, 'denied', `Permission check ${name} was not denied`);
    }
    const probe = await contents.executeJavaScript(`(async () => {
      const result = { notifications: 'unavailable', audio: 'unavailable', video: 'unavailable' };
      if (typeof Notification !== 'undefined') {
        try {
          result.notifications = await Promise.race([
            Notification.requestPermission(),
            new Promise(resolve => setTimeout(() => resolve('timeout'), 2000))
          ]);
        } catch (error) {
          result.notifications = error.name || 'error';
        }
      }
      if (navigator.mediaDevices && typeof navigator.mediaDevices.getUserMedia === 'function') {
        const attempt = async constraints => {
          try {
            const stream = await navigator.mediaDevices.getUserMedia(constraints);
            stream.getTracks().forEach(track => track.stop());
            return 'granted';
          } catch (error) {
            return error.name || error.message || 'error';
          }
        };
        result.audio = await Promise.race([attempt({ audio: true }), new Promise(resolve => setTimeout(() => resolve('timeout'), 3000))]);
        result.video = await Promise.race([attempt({ video: true }), new Promise(resolve => setTimeout(() => resolve('timeout'), 3000))]);
      }
      return result;
    })()`);
    assert.notEqual(probe.notifications, 'unavailable', 'Notification API is unavailable; permission denial was not verified');
    assert.notEqual(probe.notifications, 'granted', 'Notification permission was granted');
    assert.notEqual(probe.notifications, 'timeout', 'Notification permission request hung');
    assert.match(probe.notifications, /denied/i, 'Notification permission was not denied');
    for (const kind of ['audio', 'video']) {
      assert.notEqual(probe[kind], 'unavailable', `${kind} capture API is unavailable; permission denial was not verified`);
      assert.notEqual(probe[kind], 'granted', `${kind} capture was granted`);
      assert.notEqual(probe[kind], 'timeout', `${kind} permission request hung`);
      assert.match(probe[kind], /NotAllowed|Permission|denied/i, `${kind} request returned ${probe[kind]} instead of a denial`);
    }
  });

  await check('downloads', async () => {
    const session = contents.session;
    const downloadDir = join(root, 'downloads');
    await mkdir(downloadDir, { recursive: true });
    try {
      session.setDownloadPath(downloadDir);
    } catch {}
    const trigger = async action => {
      let listener;
      const seen = new Promise(resolve => {
        let done = false;
        const finish = value => {
          if (done) return;
          done = true;
          clearTimeout(timer);
          session.removeListener('will-download', listener);
          resolve(value);
        };
        const timer = setTimeout(() => finish(null), 3000);
        listener = (event, item) => finish({
          prevented: event.defaultPrevented === true,
          state: typeof item?.getState === 'function' ? item.getState() : null,
        });
        session.on('will-download', listener);
      });
      await action();
      return seen;
    };
    let download = await trigger(() => contents.executeJavaScript(`(() => {
      const blob = new Blob(['omgui-download-probe'], { type: 'text/plain' });
      const url = URL.createObjectURL(blob);
      const link = document.createElement('a');
      link.href = url;
      link.download = 'probe.txt';
      link.style.display = 'none';
      document.body.append(link);
      link.click();
      link.remove();
      setTimeout(() => URL.revokeObjectURL(url), 500);
      return true;
    })()`));
    if (!download) download = await trigger(() => contents.downloadURL('data:text/plain,omgui-download-probe'));
    assert.ok(download, 'Download did not reach will-download');
    assert.equal(download.prevented, true, 'Download was not prevented');
    await delay(300);
    assert.deepEqual(await readdir(downloadDir), [], 'Download wrote a file');
    const defaultDownloads = join(root, 'home', 'Downloads');
    const homeDownloads = await readdir(defaultDownloads).catch(error => {
      if (error.code === 'ENOENT') return [];
      throw error;
    });
    assert.deepEqual(homeDownloads, [], 'Download wrote a file to the default folder');
  });

  await check('navigation', async () => {
    const outside = join(root, 'outside.html');
    await writeFile(outside, '<!doctype html><title>outside</title>');
    const attempt = async target => {
      const result = await contents.executeJavaScript(`(() => {
        try {
          location.href = ${JSON.stringify(target)};
          return 'assigned';
        } catch (error) {
          return 'error:' + error.name;
        }
      })()`);
      await delay(300);
      return result;
    };
    await attempt('https://example.com/omgui-security-navigation');
    assert.equal(contents.getURL(), expectedURL, 'Renderer navigated to an external URL');
    await attempt(pathToFileURL(outside).href);
    assert.equal(contents.getURL(), expectedURL, 'Renderer navigated to an outside file');
    await attempt(`${expectedURL}?probe=1`);
    assert.equal(contents.getURL(), expectedURL, 'Renderer navigated to an unexpected renderer URL');
    const framePolicy = await contents.executeJavaScript(`document.querySelector('meta[http-equiv="Content-Security-Policy"]').content`);
    assert.deepEqual(framePolicy.split(';').map(rule => rule.trim()).filter(rule => rule.startsWith('frame-src')),
      ['frame-src omgui-frame:'], 'Only extension frames may be embedded');
    const assertFrameDenied = async url => {
      await contents.executeJavaScript(`(() => {
        const frame = document.createElement('iframe');
        frame.sandbox = 'allow-scripts';
        frame.src = ${JSON.stringify(url)};
        document.body.append(frame);
        return new Promise(resolve => setTimeout(resolve, 300));
      })()`);
      assert.ok(!contents.mainFrame.frames.some(child => child.url === url), `Unauthorized frame loaded: ${url}`);
      await contents.executeJavaScript(`document.querySelector('iframe[src="${url}"]')?.remove()`);
    };
    await assertFrameDenied('omgui-frame://unknown/view.js');
    const catalog = await contents.executeJavaScript('window.omgui.extensionList()');
    const installed = catalog.find(entry => entry.manifest.trust === 'bundled' && entry.enabled);
    assert.ok(installed, 'No active bundled extension for the frame access probe');
    const id = installed.manifest.id;
    const toggle = async enabled => {
      const result = await clickProbeButton(`
        window.omgui.extensionChange(${JSON.stringify(id)}, ${JSON.stringify(installed.revision)}, '${enabled ? 'enable' : 'disable'}')
          .then(state => window.__omguiSecurityProbe = { done: true, result: {enabled: state.enabled} },
            error => window.__omguiSecurityProbe = { done: true, result: {error: error.message} });
      `);
      assert.deepEqual(result, {enabled});
    };
    await assertFrameDenied(`omgui-frame://${id}/undeclared.js`);
    await toggle(false);
    try {
      const entry = installed.manifest.contributes.tiles?.find(tile => tile.view.kind === 'frame')?.view.entry ?? 'undeclared.js';
      await assertFrameDenied(`omgui-frame://${id}/${entry}`);
    } finally {
      await toggle(true);
    }
    for (const target of ['https://example.com/', pathToFileURL(outside).href]) {
      await assertBlockedLoad(contents, target);
      await contents.loadURL(expectedURL);
      assert.equal(contents.getURL(), expectedURL, 'Renderer failed to recover from a blocked load');
    }
    const frameProbe = await contents.executeJavaScript(`(async () => {
      const element = document.createElement('iframe');
      element.src = ${JSON.stringify(expectedURL)};
      document.body.append(element);
      await new Promise(resolve => setTimeout(resolve, 300));
      let loaded = null;
      let bridge = 'none';
      try {
        loaded = element.contentWindow && element.contentWindow.location ? element.contentWindow.location.href : null;
        bridge = element.contentWindow ? typeof element.contentWindow.omgui : 'none';
      } catch (error) {
        loaded = 'blocked';
        bridge = 'blocked';
      }
      element.remove();
      return { loaded, bridge };
    })()`);
    assert.notEqual(frameProbe.loaded, expectedURL, 'Subframe loaded the renderer document');
    assert.notEqual(frameProbe.bridge, 'object', 'Subframe received the privileged bridge');
    const webview = await contents.executeJavaScript(`(() => {
      const element = document.createElement('webview');
      element.src = 'https://example.com/';
      document.body.append(element);
      const result = { guest: typeof element.getWebContentsId === 'function', tag: element.tagName.toLowerCase() };
      element.remove();
      return result;
    })()`);
    assert.equal(webview.guest, false, 'Webview guest was created');
  });

  await check('popups', async () => {
    const windowCount = () => BrowserWindow.getAllWindows().filter(window => !window.isDestroyed()).length;
    assert.equal(windowCount(), 1, 'Unexpected initial windows');
    const ungranted = await contents.executeJavaScript(`window.omgui.authorizeTileWindow('chat')`);
    assert.equal(ungranted, null, 'Tile grant was issued without user activation');
    const noGesture = await contents.executeJavaScript(`window.open('https://example.com/') === null`);
    assert.equal(noGesture, true, 'Popup opened without a user gesture');
    await delay(150);
    assert.equal(windowCount(), 1, 'Popup window was created without a gesture');
    const noGrant = await clickProbeButton(`const popup = window.open('https://example.com/'); window.__omguiSecurityProbe = { done: true, result: { opened: !!popup } };`);
    assert.equal(noGrant.opened, false, 'Popup opened without a tile grant');
    await delay(150);
    assert.equal(windowCount(), 1, 'Popup window was created without a grant');
    const forged = await clickProbeButton(`const popup = window.open('about:blank', 'omgui-tile-chat-forged'); window.__omguiSecurityProbe = { done: true, result: { opened: !!popup } };`);
    assert.equal(forged.opened, false, 'Popup opened with a forged frame name');
    await delay(150);
    assert.equal(windowCount(), 1, 'Popup window was created with a forged frame name');
    const invalidTile = await clickProbeButton(`let value; try { value = window.omgui.authorizeTileWindow('file:///tmp/index.html'); } catch (error) { value = 'error:' + error.message; } window.__omguiSecurityProbe = { done: true, result: { value } };`);
    assert.match(String(invalidTile.value), /^error:.*Invalid desktop tile/);
    await delay(150);
    assert.equal(windowCount(), 1, 'Invalid tile request created a window');
  });

  await check('approved', async () => {
    const windowCount = () => BrowserWindow.getAllWindows().filter(window => !window.isDestroyed()).length;
    const grant = await clickProbeButton(`let result; try { const name = window.omgui.authorizeTileWindow('chat'); const popup = window.open('about:blank', name); window.__omguiApprovedPopup = popup; result = { name, opened: !!popup }; } catch (error) { result = { error: error.message }; } window.__omguiSecurityProbe = { done: true, result };`);
    assert.equal(typeof grant.name, 'string', grant.error || 'Tile grant was not issued');
    assert.match(grant.name, /^omgui-tile-chat-/);
    assert.equal(grant.opened, true, 'Approved popup did not open');
    const child = await waitFor(
      () => BrowserWindow.getAllWindows().find(window => window !== mainWindow && !window.isDestroyed()),
      5_000,
      'Approved popup did not create a native window',
    );
    const childContents = child.webContents;
    try {
      await waitFor(async () => {
        const state = await childContents.executeJavaScript(`({ ready: document.readyState, url: location.href })`).catch(() => null);
        return state && state.ready === 'complete' ? state : null;
      }, 5_000, 'Approved popup did not load');
      const childPrefs = childContents.getLastWebPreferences();
      for (const [key, value] of Object.entries({
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
        webSecurity: true,
        webviewTag: false,
      })) {
        assert.equal(childPrefs[key], value, `Detached webPreferences.${key} must be ${value}`);
      }
      await assertDevToolsDisabled(childContents);
      const childProbe = await childContents.executeJavaScript(`({
        url: location.href,
        bridge: typeof window.omgui,
        require: typeof window.require,
        process: typeof window.process,
        module: typeof window.module,
        exports: typeof window.exports,
        Buffer: typeof window.Buffer
      })`);
      assert.equal(childProbe.url, 'about:blank');
      assert.equal(childProbe.bridge, 'undefined', 'Detached window received the privileged bridge');
      for (const name of ['require', 'process', 'module', 'exports', 'Buffer']) {
        assert.equal(childProbe[name], 'undefined', `${name} leaked into the detached window`);
      }
      await childContents.executeJavaScript(`(() => {
        try {
          location.href = 'https://example.com/';
          return 'assigned';
        } catch (error) {
          return 'error:' + error.name;
        }
      })()`);
      await delay(300);
      assert.equal(childContents.getURL(), 'about:blank', 'Detached renderer navigated away');
      const childPopup = await childContents.executeJavaScript(`window.open('https://example.com/') === null`, true);
      assert.equal(childPopup, true, 'Detached window opened a popup');
      const permission = await childContents.executeJavaScript(`navigator.permissions.query({name: 'microphone'}).then(p => p.state)`);
      assert.equal(permission, 'denied', 'Detached window permission was not denied');
      await assertBlockedLoad(childContents, 'https://example.com/');
    } finally {
      if (!child.isDestroyed()) {
        child.close();
        const closed = await waitFor(() => child.isDestroyed(), 2_000, 'Detached window did not close').catch(() => false);
        if (!closed && !child.isDestroyed()) child.destroy();
      }
    }
    await waitFor(() => contents.executeJavaScript('window.__omguiApprovedPopup.closed'), 5_000,
      'Renderer still sees the original named popup after close');
    const replay = await clickProbeButton(`const popup = window.open('about:blank', ${JSON.stringify(grant.name)}); window.__omguiSecurityProbe = { done: true, result: { opened: !!popup } };`);
    assert.equal(replay.opened, false, 'Popup grant was reused');
    await delay(150);
    assert.equal(windowCount(), 1, 'Unexpected popup window count');
  });

  writeResult({ ok: true, checks: results });
  app.exit(0);
}

main().catch(error => {
  const message = errorMessage(error);
  if (!results.some(entry => entry.check === currentCheck && entry.status === 'failed')) {
    results.push({ check: currentCheck, status: 'failed', message });
  }
  writeResult({ ok: false, checks: results, error: message });
  try {
    app.exit(1);
  } catch {
    process.exit(1);
  }
});
