import {randomUUID} from 'node:crypto';
import {chmod, readFile, realpath, stat, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {desktop, renderer, require} from './isolation.mjs';
import {commandTimeout, markerPath, processStart, serve} from './interactive-ipc.mjs';
import {click, composerType, cpuProfile, inspectComposer, inspectFocus, keys, projectUI, send, sessions, snapshot, waitSettle} from './interactive-ui.mjs';
import {evaluate, expectPage, ready, waitFor} from './ui.mjs';

const modifiers = ['Ctrl', 'Alt', 'Shift', 'Meta'];
const commonKeys = ['Enter', 'Escape', 'Tab', 'Space', 'Backspace', 'Delete', 'Home', 'End', 'PageUp', 'PageDown', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'F1–F24', 'letters and digits'];

async function boot() {
  const root = process.env.OMGUI_SMOKE_ROOT;
  const token = process.env.OMGUI_INTERACTIVE_TOKEN;
  const stateFile = process.env.OMGUI_INTERACTIVE_STATE;
  const address = process.env.OMGUI_INTERACTIVE_SOCKET;
  if (!process.versions.electron || process.env.OMGUI_INTERACTIVE !== '1' || !root || !token || !stateFile || !address) {
    throw new Error('Launch the isolated Electron driver through node tooling/omgui-dev.mjs.');
  }
  const started = await processStart(process.pid);
  await waitFor(async () => {
    const state = JSON.parse(await readFile(stateFile, 'utf8'));
    if (state.root !== root || state.token !== token) throw new Error('The driver launch was replaced.');
    return state.pid === process.pid && state.started === started;
  }, () => 'The controller did not confirm ownership of this Electron process.');
  if (await readFile(markerPath(root), 'utf8') !== token) throw new Error('The Electron profile is not an owned isolated directory.');

  const {app, BrowserWindow, clipboard, contentTracing, dialog, shell} = require('electron');
  const profile = join(root, 'electron');
  app.disableHardwareAcceleration();
  app.setPath('userData', profile);
  app.setPath('sessionData', profile);
  app.on('session-created', session => session.enableNetworkEmulation({offline: true}));
  shell.openExternal = async () => { throw new Error('Opening external applications is disabled in the isolated driver.'); };
  shell.openPath = async () => 'Opening host applications is disabled in the isolated driver.';
  shell.showItemInFolder = () => {};
  app.relaunch = () => { throw new Error('Use cleanup and launch to restart the isolated driver.'); };
  let clipboardText = '';
  clipboard.readText = () => clipboardText;
  clipboard.writeText = text => { clipboardText = text; };
  dialog.showSaveDialog = async () => ({canceled: true, filePath: undefined});
  let pendingFolder;
  dialog.showOpenDialog = async (_parent, options) => {
    let folder;
    if (options?.properties?.includes('openDirectory')) {
      if (options.title === 'Choose a working folder for this chat') folder = join(root, 'standalone');
      else if (options.title === 'Choose a project folder' && pendingFolder) {
        folder = pendingFolder;
        pendingFolder = undefined;
      }
    }
    if (!folder) return {canceled: true, filePaths: []};
    if (await realpath(folder) !== folder) throw new Error('The fixture folder no longer belongs to this isolate.');
    return {canceled: false, filePaths: [folder]};
  };
  const notices = [];
  const record = entry => {
    notices.push({at: new Date().toISOString(), ...entry});
    if (notices.length > 200) notices.shift();
  };
  app.on('web-contents-created', (_event, contents) => {
    contents.on('console-message', (details, level, message, line, source) => {
      record({webContentsId: contents.id, level: details.level ?? ['verbose', 'info', 'warning', 'error'][level],
        message: (details.message ?? message).slice(0, 8_000), line: details.lineNumber ?? line, source: details.sourceId ?? source});
    });
    contents.on('render-process-gone', (_event, details) => {
      record({webContentsId: contents.id, level: 'error', message: `Renderer gone: ${details.reason} (${details.exitCode})`});
    });
  });
  let primary;
  let startupError;
  let initialized = false;
  let closing = false;
  let busy;
  let tracing = false;
  app.once('browser-window-created', (_event, window) => {
    primary = window;
    void ready(window).then(contents => expectPage(contents, 'the workbench with an available offline Codex session',
      ({button, composer, ready}) => ready(composer) && ready(button('Start session')))).then(() => { initialized = true; }, error => {
      startupError = error.message;
      console.error(error);
    });
  });

  function windowInfo(window) {
    return {id: window.id, title: window.getTitle(), url: window.webContents.getURL(),
      visible: window.isVisible(), focused: window.isFocused(), main: window === primary};
  }

  function shutdown() {
    if (closing) return;
    closing = true;
    setTimeout(() => app.quit(), 25).unref();
    setTimeout(() => app.exit(0), 4_000).unref();
  }

  async function artifact(extension, data) {
    const path = join(root, 'artifacts', `${randomUUID()}.${extension}`);
    await writeFile(path, data, {flag: 'wx', mode: 0o600});
    return {path};
  }

  const server = await serve(`\0${address}`, token, async ([command, arg, value, ...rest]) => {
    if (command === 'status') {
      if (closing) return {status: 'stopping'};
      if (startupError) return {status: 'failed', error: startupError};
      if (!initialized) return {status: 'starting'};
      if (!primary || primary.isDestroyed() || primary.webContents.isCrashed()) return {status: 'failed', error: 'The workbench window closed or its renderer crashed.'};
      return {status: 'ready', windows: BrowserWindow.getAllWindows().map(windowInfo), tracing, busy};
    }
    if (command === 'cleanup') {
      shutdown();
      return {stopping: true};
    }
    if (command === 'console') return {messages: notices.slice(-Math.min(200, Number(arg ?? 50) || 50))};
    if (closing || !initialized) throw new Error('The isolated workbench is not ready. Use status.');
    if (busy) throw new Error(`The driver is still executing ${busy}. Use status or cleanup.`);
    const window = BrowserWindow.getFocusedWindow() ?? primary;
    if (!window || window.isDestroyed() || window.webContents.isCrashed()) throw new Error('No usable Electron window. Use cleanup and launch to restart.');
    const contents = window.webContents;
    const workbench = primary && !primary.isDestroyed() ? primary.webContents : contents;
    let timer;
    busy = command;
    const response = (async () => {
      if (['session', 'project', 'send', 'composer'].includes(command)) {
        if (workbench.getURL() !== renderer.href) throw new Error('No local workbench renderer is available.');
        primary.show();
        primary.focus();
        workbench.focus();
      } else if (['press', 'keys', 'click'].includes(command)) {
        window.focus();
        contents.focus();
      }
      switch (command) {
        case 'session': return sessions(workbench, arg, value, (action, name) => projectUI(workbench, action, name));
        case 'project': return projectUI(workbench, arg, value, async (name, pick) => {
          if (!['orchard', 'station'].includes(name)) throw new Error('Choose the orchard or station fixture.');
          pendingFolder = join(root, name);
          try { return await pick(); } finally { pendingFolder = undefined; }
        });
        case 'composer': return composerType(workbench, value);
        case 'press': return keys(contents, [arg]);
        case 'keys': return arg === undefined ? {keys: commonKeys, modifiers, chord: 'Ctrl+Shift+P'} : keys(contents, [arg, value, ...rest].filter(key => key !== undefined));
        case 'click': return click(contents, arg, value);
        case 'snapshot': return {window: windowInfo(window), focus: await inspectFocus(contents), ...await snapshot(contents)};
        case 'inspect':
          if (arg === 'windows') return {windows: BrowserWindow.getAllWindows().map(windowInfo)};
          if (arg === 'focus') return {window: window.id, focus: await inspectFocus(contents)};
          if (arg === 'input') return inspectComposer(workbench);
          if (arg === 'text') return {window: window.id, text: await evaluate(contents, () => document.body.innerText.slice(0, 150_000))};
          throw new Error('Inspect focus, windows, text, or composer.');
        case 'send': return send(workbench, arg);
        case 'wait-settle': return waitSettle(workbench, Math.min(Number(arg ?? 10_000) || 10_000, 20_000));
        case 'screenshot': {
          const image = await contents.capturePage();
          if (image.isEmpty()) throw new Error('Chromium returned an empty screenshot. Ensure the window is visible.');
          return {...await artifact('png', image.toPNG()), ...image.getSize(), window: window.id};
        }
        case 'profile': {
          const durationMs = Math.max(100, Math.min(Number(arg ?? 1_000) || 1_000, 10_000));
          const data = await cpuProfile(contents, durationMs);
          return {...await artifact('cpuprofile', JSON.stringify(data)), durationMs, window: window.id};
        }
        case 'trace': {
          if (arg === 'start') {
            if (tracing) throw new Error('A trace is already recording. Use trace stop.');
            await contentTracing.startRecording({included_categories: ['devtools.timeline', 'blink', 'cc', 'v8', 'toplevel']});
            tracing = true;
            return {recording: true};
          }
          if (arg !== 'stop' || !tracing) throw new Error('No trace is recording. Use trace start first.');
          const path = join(root, 'artifacts', `${randomUUID()}.pftrace`);
          try {
            await contentTracing.stopRecording(path);
            await chmod(path, 0o600);
            const {size} = await stat(path);
            if (!size) throw new Error('Chromium returned an empty trace.');
            return {path, bytes: size, recording: false};
          } finally {
            tracing = false;
          }
        }
        default: throw new Error(`Unknown driver command ${JSON.stringify(command)}.`);
      }
    })().finally(() => { busy = undefined; });
    try {
      return await Promise.race([response, new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error(`${command} timed out. Check status and console; use cleanup if the renderer remains blocked.`)), commandTimeout);
      })]);
    } finally {
      clearTimeout(timer);
    }
  });
  app.on('will-quit', () => server.close());
  process.on('SIGTERM', shutdown);
  require(join(desktop, 'dist', 'main.cjs'));
}

await boot().catch(error => {
  console.error(error);
  if (process.versions.electron) require('electron').app.exit(1);
  else process.exitCode = 1;
});
