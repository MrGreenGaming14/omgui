import assert from 'node:assert/strict';
import {writeFileSync} from 'node:fs';
import {join} from 'node:path';
import {pathToFileURL} from 'node:url';
import {require} from './isolation.mjs';
import {reporter} from './metric.mjs';
import {ready, screenshot} from './ui.mjs';

const electron = require('electron');
const {app, Menu} = electron;
const root = process.env.OMGUI_SMOKE_ROOT;
assert.ok(root && process.env.OMGUI_CHECK_FILES, 'Use node tooling/omgui-dev.mjs verify to launch an isolated check');
const profile = join(root, 'electron');
app.disableHardwareAcceleration();
app.setPath('userData', profile);
app.setPath('sessionData', profile);
if (process.platform === 'win32') app.commandLine.appendSwitch('disable-features', 'CalculateNativeWinOcclusion');
app.on('session-created', session => session.enableNetworkEmulation({offline: true}));

function fail(error) {
  console.error(error);
  app.exit(1);
}

async function start() {
  const files = JSON.parse(process.env.OMGUI_CHECK_FILES);
  const checks = await Promise.all(files.map(file => import(pathToFileURL(file))));
  const [first] = checks;
  let completed = false;
  function complete() {
    writeFileSync(join(root, 'verified'), 'complete');
    completed = true;
  }
  for (const check of checks) await check.before?.(electron);
  app.on(first.quitEvent ?? 'before-quit', () => {
    if (!completed) fail(new Error('Desktop quit before verification completed'));
  });
  app.on('browser-window-created', () => {
    assert.equal(Menu.getApplicationMenu(), null, 'Workspace windows must not acquire the stock Electron menu');
  });
  app.once('browser-window-created', (_event, window) => {
    async function exercise() {
      if (first.group) await ready(window);
      for (const [index, check] of checks.entries()) {
        if (first.group) writeFileSync(join(root, 'current-check'), String(index));
        await check.run({window, electron, root, complete, metric: reporter(root, files[index])});
      }
      if (first.group) writeFileSync(join(root, 'current-check'), '');
      if (first.ownsQuit) return;
      if (process.env.OMGUI_SCREENSHOT && !window.isDestroyed()) await screenshot(window.webContents);
      complete();
      if (first.closeWindow) window.close();
      else app.quit();
    }
    void exercise().catch(async error => {
      if (!window.isDestroyed()) {
        await screenshot(window.webContents).catch(cause => console.error('Screenshot failed:', cause));
      }
      fail(error);
    });
  });
  require('./dist/main.cjs');
}

if (process.argv.includes('--second-launch')) {
  app.whenReady().then(() => app.exit(app.requestSingleInstanceLock() ? 1 : 0));
} else {
  await start().catch(fail);
}
