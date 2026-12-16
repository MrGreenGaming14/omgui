import assert from 'node:assert/strict';
import {once} from 'node:events';
import {click, keys} from '../../../../tooling/driver/interactive-ui.mjs';
import {chooseByKeyboard, clickButton, evaluate, focusWindow, press, ready} from '../../../../tooling/driver/ui.mjs';

export async function run({window, electron: {BrowserWindow}}) {
  await ready(window);
  const fixture = new BrowserWindow({parent: window});
  const contents = fixture.webContents;
  const html = `<button autofocus aria-disabled="true">Unavailable</button>
    <button>Choose</button>
    <section data-pane="one"><span role="tab" data-tile="chat"></span><button id="pane">Choose</button></section>
    <section data-active-tile="custom"><div class="tile-mount"><button id="tile">Choose</button></div></section>
    <button id="changing"><span>Changing</span></button>
    <button id="replacement">Remount</button><button id="close">Close</button>`;
  await fixture.loadURL(`data:text/html,${encodeURIComponent(html)}`);
  await focusWindow(fixture);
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
  contents.once('page-title-updated', () => fixture.destroy());
  const destroyed = once(contents, 'destroyed');
  assert.deepEqual(await click(contents, 'Close', 'button'), {clicked: 'Close', role: 'button'});
  await destroyed;
}
