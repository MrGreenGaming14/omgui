import assert from 'node:assert/strict';
import {once} from 'node:events';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {renderer, shellQuote} from '../../../../tooling/driver/isolation.mjs';
import {waitFor, ready, chooseByKeyboard, clickAndType, clickButton, clickTab, expectPage, focusWindow, press, screenshot, focusButtonByKeyboard, chooseFromPicker} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {protocolLog} from '../../../../tooling/driver/fixtures/codex.mjs';

async function exercisePaneSplitMenu(window, BrowserWindow) {
  const contents = window.webContents;
  await once(contents, 'did-finish-load');
  assert.equal(contents.getURL(), renderer.href);
  await focusWindow(window);
  window.setContentSize(1280, 800);

  const initial = await expectPage(contents, 'the Chat pane in the empty workspace', ({paneFor, paneIds, tabFor, visible}) => {
    const chat = tabFor('chat');
    return innerWidth === 1280 && innerHeight === 800 && visible(chat) && chat.getAttribute('aria-selected') === 'true' &&
      {chat: paneFor('chat').dataset.pane, panes: paneIds()};
  });
  await expectPage(contents, 'tile actions clear of the native Linux window controls', () => {
    const overlay = navigator.windowControlsOverlay;
    if (!overlay?.visible) return false;
    const safe = overlay.getTitlebarAreaRect();
    return [...document.querySelectorAll('.tile-bar')].every(bar => {
      const rect = bar.getBoundingClientRect();
      return rect.top === 0 && rect.left >= safe.left && rect.right <= safe.right && rect.bottom >= safe.bottom;
    });
  });
  window.setContentSize(360, 600);
  await expectPage(contents, 'compact navigation clear of the window buttons at minimum width', ({button, visible}) => {
    const safe = navigator.windowControlsOverlay.getTitlebarAreaRect();
    return innerWidth === 360 && ['Sessions', 'Manage tiles'].every(label => {
      const control = button(label);
      if (!visible(control)) return false;
      const rect = control.getBoundingClientRect();
      return rect.left >= safe.left && rect.right <= safe.right && rect.top < safe.bottom;
    });
  });
  window.setContentSize(1280, 800);
  await expectPage(contents, 'Chat tab after leaving compact mode', ({tabFor, visible}) => visible(tabFor('chat')));
  const expectChoice = (pane, title, added) => expectPage(contents, `the ${title} choice in the open ${pane} split menu`,
    ({button, menu, paneFor, paneIds, ready, visible}, pane, title, count) =>
      visible(menu) && menu.closest('[data-pane]') === paneFor(pane) && ready(button(title, menu)) && paneIds().length === count,
    pane, title, initial.panes.length + added);
  const expectNeighbor = (pane, paneId, tile, side, added) => expectPage(contents, `a new ${tile} pane ${side} of ${pane}`,
    ({menu, paneFor, paneIds, paneRect, tabFor}, pane, paneId, tile, side, count) => {
      const source = paneRect(pane);
      const neighbor = paneRect(tile);
      const id = paneFor(tile)?.dataset.pane;
      if (menu || paneIds().length !== count || paneFor(pane)?.dataset.pane !== paneId || !id || id === paneId ||
          !source || !neighbor?.width || !neighbor.height || tabFor(tile).getAttribute('aria-selected') !== 'true') return null;
      const aligned = (a, b) => Math.abs(a - b) <= 1;
      const placed = side === 'right'
        ? source.right <= neighbor.left + 1 && aligned(source.top, neighbor.top) && aligned(source.bottom, neighbor.bottom)
        : source.bottom <= neighbor.top + 1 && aligned(source.left, neighbor.left) && aligned(source.right, neighbor.right);
      return placed && id;
    }, pane, paneId, tile, side, initial.panes.length + added);

  await clickButton(contents, 'Add tile', {pane: 'chat'});
  const labels = await expectPage(contents, 'the opened Chat Plus menu', ({menu, paneFor, visible}) =>
    visible(menu) && menu.closest('[data-pane]') === paneFor('chat') && menu.innerText.split('\n').map(line => line.trim()));
  const [right, down, catalog] = ['Split right', 'Split down', 'Add tile'].map(label => labels.indexOf(label));
  assert.ok(right >= 0 && right < down && down < catalog, `Expected Split right, Split down, then Add tile; got ${labels.join(', ')}`);
  await screenshot(contents, 'pane-split-menu');
  await clickButton(contents, 'Decisions', 'menu');
  await expectPage(contents, 'Decisions selected as a second Chat pane tab with no extra pane',
    ({menu, paneFor, paneIds, tabFor, visible}, {chat, panes}) => {
      const decisions = tabFor('decisions');
      const ids = paneIds();
      return !menu && visible(decisions) && decisions.getAttribute('aria-selected') === 'true' &&
        tabFor('chat')?.getAttribute('aria-selected') === 'false' && paneFor('chat')?.dataset.pane === chat &&
        paneFor('decisions')?.dataset.pane === chat && ids.length === panes.length && ids.every((id, index) => id === panes[index]);
    }, initial);
  await clickTab(contents, 'chat');

  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Split right', 'menu');
  await expectChoice('chat', 'Composer', 0);
  await clickButton(contents, 'Composer', 'menu');
  const composerPane = await expectNeighbor('chat', initial.chat, 'composer', 'right', 1);

  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Split down', 'menu');
  await expectChoice('chat', 'Notes', 1);
  await chooseByKeyboard(contents, 'Notes');
  await expectNeighbor('chat', initial.chat, 'notes', 'below', 2);

  await clickButton(contents, 'Arrange layout', {pane: 'composer'});
  await clickButton(contents, 'Split vertically', 'menu');
  await expectChoice('composer', 'Decisions', 2);
  await clickButton(contents, 'Decisions', 'menu');
  await expectNeighbor('composer', composerPane, 'decisions', 'below', 3);
  await clickTab(contents, 'chat');
  const chatTab = ({tabFor}) => tabFor('chat');
  const returnButton = ({button}) => button('Return to workspace');
  const openPalette = (target, locate) => press(target, 'K', {
    in: locate, modifiers: ['control'],
    until: ({commandPalette}) => commandPalette?.querySelector('input') === document.activeElement,
  });
  const openCatalog = (target, locate) => press(target, 'P', {
    in: locate, modifiers: ['control', 'shift'],
    until: ({tileCatalog}) => tileCatalog?.querySelector('input') === document.activeElement,
  });
  await openPalette(contents, chatTab);
  await press(contents, 'K', {
    in: ({commandPalette}) => commandPalette?.querySelector('input'), modifiers: ['control'],
    until: ({commandPalette, tabFor}) => !commandPalette && document.activeElement === tabFor('chat'),
  });
  await openPalette(contents, chatTab);
  await chooseFromPicker(contents, 'commandPalette', 'keyboard shortcuts', 'Keyboard shortcuts');
  await expectPage(contents, 'the working Keyboard shortcuts command', ({commandPalette, visible}) =>
    !commandPalette && visible(document.querySelector('dialog[open][aria-label="Keyboard shortcuts"]')));
  await clickButton(contents, 'Close');
  await clickTab(contents, 'chat');
  await openCatalog(contents, chatTab);
  await chooseFromPicker(contents, 'tileCatalog', 'files', 'Files');
  await expectPage(contents, 'Files added to the focused Chat pane', ({paneFor, tabFor}) =>
    paneFor('files') === paneFor('chat') && tabFor('files')?.getAttribute('aria-selected') === 'true');
  await clickButton(contents, 'Close Files', {pane: 'chat'});

  await clickButton(contents, 'Open in a window', {pane: 'composer'});
  const detached = await waitFor(() => BrowserWindow.getAllWindows().find(candidate => candidate !== window),
    () => 'Composer did not open in a native Electron window');
  const child = detached.webContents;
  await focusWindow(detached);
  assert.equal(await child.executeJavaScript('navigator.windowControlsOverlay?.visible ?? false'), false,
    'detached tiles retain their native title bar');
  await focusButtonByKeyboard(child, 'Return to workspace');
  await openPalette(child, returnButton);
  await chooseFromPicker(child, 'commandPalette', 'open tile catalog', 'Open tile catalog');
  await expectPage(child, 'the Tile catalog opened by the command from the detached window', ({tileCatalog, commandPalette}) =>
    !commandPalette && tileCatalog?.querySelector('input') === document.activeElement);
  await press(child, 'Escape', {
    in: ({tileCatalog}) => tileCatalog?.querySelector('input'),
    until: ({button, tileCatalog}) => !tileCatalog && document.activeElement === button('Return to workspace'),
  });

  await focusWindow(window);
  await clickTab(contents, 'chat');
  await focusWindow(detached);
  await focusButtonByKeyboard(child, 'Return to workspace');
  await openCatalog(child, returnButton);
  await chooseFromPicker(child, 'tileCatalog', 'files', 'Files');
  await expectPage(contents, 'the detached catalog added Files to Composer’s pane', ({paneFor, tabFor}) =>
    paneFor('files') === paneFor('composer') && tabFor('files')?.getAttribute('aria-selected') === 'true');
  await focusWindow(window);
  await clickButton(contents, 'Close Files', {pane: 'composer'});
  await focusWindow(detached);
  await chooseByKeyboard(child, 'Return to workspace', null, {closesWindow: true});
  await waitFor(() => detached.isDestroyed(), () => 'Composer did not return to the workspace');
  await focusWindow(window);
  await clickTab(contents, 'decisions');
  await screenshot(contents, 'pane-split-layout');
  for (const [title, tile, action] of [
    ['Models', 'screen.models', 'Model settings'],
    ['Agent Definitions', 'screen.agents', 'Choose project folder…'],
    ['Workflows', 'screen.workflows', 'New workflow'],
  ]) {
    await clickTab(contents, 'chat');
    await openCatalog(contents, chatTab);
    await chooseFromPicker(contents, 'tileCatalog', title.toLowerCase(), title);
    await expectPage(contents, `the ${title} screen opened from the tile catalog`, ({button, tabFor, visible}, tile, title, action) =>
      tabFor(tile)?.getAttribute('aria-selected') === 'true' &&
      visible(document.querySelector(`[role="region"][aria-label="${title}"]`)) &&
      !!button(action, document.querySelector(`[role="region"][aria-label="${title}"]`)),
    tile, title, action);
  }
  await clickTab(contents, 'screen.models');
  await clickAndType(contents, '[aria-label="Models"] input[type="search"]', 'retain-search');
  await clickTab(contents, 'chat');
  await expectPage(contents, 'Chat selected before returning to Models', ({tabFor}) =>
    tabFor('chat')?.getAttribute('aria-selected') === 'true');
  await clickTab(contents, 'screen.models');
  await expectPage(contents, 'the Models draft survives switching tabs', () =>
    document.querySelector('[aria-label="Models"] input[type="search"]')?.value === 'retain-search');
  await clickTab(contents, 'screen.workflows');
  await screenshot(contents, 'domain-screens');
  const loaded = once(contents, 'did-finish-load');
  contents.reload();
  await loaded;
  await expectPage(contents, 'Models, Agent Definitions, and Workflows persist across reload', ({tabFor, visible}) =>
    ['screen.models', 'screen.agents', 'screen.workflows'].every(tile => visible(tabFor(tile))) &&
    tabFor('screen.workflows')?.getAttribute('aria-selected') === 'true');
  await clickTab(contents, 'screen.models');
  await clickButton(contents, 'Open in a window', {pane: 'screen.models'});
  const modelsWindow = await waitFor(() => BrowserWindow.getAllWindows().find(candidate => candidate !== window),
    () => 'Models did not open in a detached window');
  await expectPage(modelsWindow.webContents, 'the Models screen in its detached window', ({button, visible}) =>
    visible(document.querySelector('[role="region"][aria-label="Models"]')) && !!button('Model settings'));
  await focusWindow(modelsWindow);
  await chooseByKeyboard(modelsWindow.webContents, 'Return to workspace', null, {closesWindow: true});
  await waitFor(() => modelsWindow.isDestroyed(), () => 'Models did not return to the workspace');
}

export async function verify({open, env, root, fixture}) {
  await fixture('omp', new URL('../../../../tooling/driver/fixtures/omp.mjs', import.meta.url));
  const guard = `#!/bin/sh\nif [ "$#" -ne 1 ] || [ "$1" != --version ]; then\n  printf '%s\\n' '{"event":"harness-launch"}' >> ${shellQuote(protocolLog(root))}\nfi\nexit 127\n`;
  await writeFile(join(env.PATH, 'codex'), guard, {mode: 0o700});
  await writeFile(protocolLog(root), '');
  await open();
  assert.deepEqual(await protocolFrames(root), [], 'Using layout commands must not launch or contact a harness');
}

export async function run({window, electron: {BrowserWindow}}) {
  return exercisePaneSplitMenu(window, BrowserWindow);
}
