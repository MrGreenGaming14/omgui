import assert from 'node:assert/strict';
import {once} from 'node:events';
import {rm} from 'node:fs/promises';
import {fileURLToPath} from 'node:url';
import {click, keys} from './interactive-ui.mjs';
import {childRun, isolate, require} from './isolation.mjs';
import {chooseByKeyboard, clickButton, evaluate, focusWindow, press} from './ui.mjs';

async function exercise(window) {
  const contents = window.webContents;
  const html = `<button autofocus aria-disabled="true">Unavailable</button>
    <button>Choose</button>
    <section data-pane="one"><span role="tab" data-tile="chat"></span><button id="pane">Choose</button></section>
    <section data-active-tile="custom"><div class="tile-mount"><button id="tile">Choose</button></div></section>
    <button id="changing"><span>Changing</span></button>
    <button id="replacement">Remount</button><button id="close">Close</button>`;
  await window.loadURL(`data:text/html,${encodeURIComponent(html)}`);
  await focusWindow(window);
  await evaluate(contents, () => {
    window.events = [];
    document.addEventListener('keydown', event => {
      if (event.target.matches('[aria-disabled]')) window.events.push(event.ctrlKey ? `Ctrl+${event.key}` : event.key);
    });
    document.addEventListener('click', event => window.events.push(event.target.closest('button').id));
  });
  await keys(contents, ['Escape', 'ArrowDown', 'Ctrl+N']);
  assert.deepEqual(await evaluate(contents, () => window.events.splice(0)), ['Escape', 'ArrowDown', 'Ctrl+n']);
  await chooseByKeyboard(contents, 'Choose', {pane: 'chat'});
  await chooseByKeyboard(contents, 'Choose', {userTile: 'custom'});
  assert.deepEqual(await evaluate(contents, () => window.events.splice(0)), ['Tab', 'pane', 'tile']);
  await evaluate(contents, () => {
    const changing = document.getElementById('changing');
    changing.scrollIntoView = () => {
      window.framesSeen = 0;
      requestAnimationFrame(function replace() {
        changing.firstChild.replaceWith(changing.firstChild.cloneNode(true));
        if (++window.framesSeen < 2) requestAnimationFrame(replace);
      });
    };
    const button = document.getElementById('replacement');
    button.scrollIntoView = () => requestAnimationFrame(() => button.replaceWith(button.cloneNode(true)));
  });
  const dispatches = [];
  const onDispatch = () => dispatches.push(evaluate(contents, () => window.framesSeen));
  await clickButton(contents, 'Changing', null, {onDispatch});
  await press(contents, 'End', {in: () => {
    requestAnimationFrame(() => {
      window.framesSeen++;
      requestAnimationFrame(() => window.framesSeen++);
    });
    return document.activeElement;
  }, onDispatch});
  assert.deepEqual(await Promise.all(dispatches), [2, 4]);
  await click(contents, 'Remount', 'button');
  assert.deepEqual(await evaluate(contents, () => window.events), ['changing', 'replacement']);
  await evaluate(contents, () => document.getElementById('close').addEventListener('click', () => { document.title = 'Close'; }));
  contents.once('page-title-updated', () => window.destroy());
  const destroyed = once(contents, 'destroyed');
  assert.deepEqual(await click(contents, 'Close', 'button'), {clicked: 'Close', role: 'button'});
  await destroyed;
}

if (process.versions.electron) {
  const {app, BrowserWindow, Menu} = require('electron');
  app.disableHardwareAcceleration();
  Menu.setApplicationMenu(null);
  const closed = once(app, 'window-all-closed');
  Promise.all([closed, app.whenReady().then(() => exercise(new BrowserWindow()))]).then(() => app.exit(0), error => {
    console.error(error);
    app.exit(1);
  });
} else {
  const {root, env, electron} = await isolate();
  try {
    const flags = process.env.OMGUI_SMOKE_NO_SANDBOX === '1' ? ['--no-sandbox'] : [];
    await childRun('Driver input', electron, [...flags, fileURLToPath(import.meta.url)], env, 15_000, {processGroup: true});
  } finally {
    await rm(root, {recursive: true, force: true});
  }
}
