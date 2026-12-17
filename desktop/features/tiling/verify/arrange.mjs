import assert from 'node:assert/strict';
import {once} from 'node:events';
import {readFile} from 'node:fs/promises';
import {join} from 'node:path';
import {appData, renderer} from '../../../../tooling/driver/isolation.mjs';
import {waitFor, chooseByKeyboard, click, clickButton, clickTab, expectPage, focusWindow, screenshot, selectSession, typeMessage, resizeBetween, viewport} from '../../../../tooling/driver/ui.mjs';
import {approvalTurn, orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';

function lockedGeometry({paneFor, paneRect}) {
  const sidebar = paneRect('sidebar');
  const chat = paneRect('chat');
  const composer = paneRect('composer');
  if (!document.querySelector('.tile-workbench[data-locked="true"]') ||
      !sidebar || !chat || !composer || paneFor('decisions') !== paneFor('chat')) return null;
  const tabs = [...paneFor('chat').querySelectorAll('[role="tab"]')]
    .map(tab => [tab.dataset.tile, tab.getAttribute('aria-selected')]);
  return {sidebar, chat, composer, tabs};
}

export async function exerciseTiling(window, BrowserWindow) {
  const contents = window.webContents;
  const reply = approvalTurn.remainder.trim();
  const draft = 'An unsent orchard draft across pane changes';
  const expectWork = () => expectPage(contents, 'the orchard chat and retained draft',
    ({composer, hasMessage, headingIs}, title, reply, draft) => headingIs(title) && hasMessage(reply) &&
      composer?.value === draft, orchard.prompt, reply, draft);
  const expectDecisions = () => expectPage(contents, 'a selected Decisions tab with its own content instead of chat',
    ({tabFor, transcript, visible}) => tabFor('decisions')?.getAttribute('aria-selected') === 'true' &&
      visible(document.querySelector('[aria-label="Pending decisions"]')) && !visible(transcript));
  const split = async (pane, direction, tileName) => {
    await clickButton(contents, 'Arrange layout', {pane});
    await clickButton(contents, `Split ${direction}`, 'menu');
    await clickButton(contents, tileName, 'menu');
  };

  await click(contents, 'the Message composer', ({composer}) => composer, {
    until: ({composer}) => document.activeElement === composer,
  });
  await typeMessage(contents, draft);
  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Decisions', 'menu');
  await expectDecisions();
  await clickTab(contents, 'chat');
  await expectWork();

  await split('chat', 'vertically', 'Composer');
  await expectPage(contents, 'the composer in a new pane below chat', ({paneRect}) => {
    const chat = paneRect('chat');
    const composer = paneRect('composer');
    return chat && composer && chat.bottom <= composer.top + 1 && Math.abs(chat.left - composer.left) <= 1;
  });
  await split('composer', 'horizontally', 'Decisions');
  const widthBefore = await expectPage(contents, 'two lower panes nested below chat and beside Sessions', ({paneRect}) => {
    const sidebar = paneRect('sidebar');
    const chat = paneRect('chat');
    const composer = paneRect('composer');
    const decisions = paneRect('decisions');
    return sidebar && chat && composer && decisions && sidebar.right <= chat.left + 1 &&
      chat.bottom <= composer.top + 1 && Math.abs(composer.top - decisions.top) <= 1 &&
      composer.right <= decisions.left + 1 && composer.width;
  });
  await resizeBetween(contents, 'composer', 'decisions', {x: 64, y: 0});
  await expectPage(contents, 'a wider Composer pane after dragging its divider',
    ({paneRect}, width) => paneRect('composer')?.width > width + 30, widthBefore);

  await clickButton(contents, 'Maximize pane', {pane: 'composer'});
  await expectPage(contents, 'Composer maximized with its draft and the other panes hidden',
    ({composer, paneRect}, draft) => composer?.value === draft && paneRect('composer')?.width > innerWidth * 0.9 &&
      !paneRect('chat') && !paneRect('sidebar') && !paneRect('decisions'), draft);
  await clickButton(contents, 'Restore pane', {pane: 'composer'});
  await expectWork();

  await clickButton(contents, 'Open in a window', {pane: 'composer'});
  const detached = await waitFor(() => BrowserWindow.getAllWindows().find(candidate => candidate !== window),
    () => 'Composer did not open in a native Electron window');
  await expectPage(detached.webContents, 'the same draft in the detached Composer',
    ({composer, visible}, draft) => visible(document.querySelector('[data-detached-tile="composer"]')) &&
      composer?.value === draft, draft);
  assert.deepEqual(await detached.webContents.executeJavaScript(`({
    ownBridge: Object.hasOwn(window, 'omgui'),
    bridge: typeof window.omgui,
    require: typeof window.require,
    process: typeof window.process,
    noOpener: window.opener === null,
  })`), {ownBridge: false, bridge: 'undefined', require: 'undefined', process: 'undefined', noOpener: true},
    'The detached document must not receive the trusted renderer bridge, Node globals, or an opener');
  await expectPage(contents, 'chat and a dock placeholder without a duplicate Composer',
    ({button, composer, hasMessage, paneFor, ready}, reply) => !composer && hasMessage(reply) &&
      ready(button('Show window', paneFor('composer') ?? null)), reply);
  await focusWindow(detached);
  await clickButton(detached.webContents, 'Return to workspace', undefined, {closesWindow: true});
  await waitFor(() => detached.isDestroyed(), () => 'Returning Composer did not close its native window');
  await focusWindow(window);
  await expectWork();

  await viewport(window, 620, 740, true);
  await selectSession(contents, station, orchard, {compact: true});
  await selectSession(contents, orchard, station, {compact: true, expected: reply});
  await viewport(window, 620, 740, true);
  await expectWork();
  await screenshot(contents, 'compact');
  await viewport(window, 1280, 800, false);
  await expectWork();
  await screenshot(contents);

  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await chooseByKeyboard(contents, 'Move tile here');
  await chooseByKeyboard(contents, 'Decisions');
  await expectPage(contents, 'Decisions moved into the Chat stack and no longer has its own pane',
    ({paneFor, paneRect}) => paneFor('chat') && paneFor('chat') === paneFor('decisions') &&
      Math.abs(paneRect('composer')?.right - paneRect('chat')?.right) <= 1);
  await clickTab(contents, 'chat');
  const heightBefore = await expectPage(contents, 'the height of chat above the Composer pane',
    ({paneRect}) => paneRect('composer') && paneRect('chat')?.height);
  await clickButton(contents, 'Close Composer', {pane: 'composer'});
  await expectPage(contents, 'closing Composer collapsed the empty pane and made Chat taller',
    ({composer, paneRect, tabFor}, height, draft) => !tabFor('composer') &&
      paneRect('chat')?.height > height + 30 && composer?.value === draft, heightBefore, draft);

  await split('chat', 'vertically', 'Composer');
  const beforeResize = await expectPage(contents, 'the new horizontal divider below chat',
    ({paneRect}) => paneRect('composer') && paneRect('chat')?.height);
  await resizeBetween(contents, 'chat', 'composer', {x: 0, y: 56});
  await expectPage(contents, 'a taller Chat after dragging the horizontal divider',
    ({paneRect}, height) => paneRect('chat')?.height > height + 30, beforeResize);
  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await clickButton(contents, 'Lock layout', 'menu');
  await expectPage(contents, 'locked panes without add, close, detach, maximize, or resize controls', ({button, visible}) =>
    document.querySelector('.tile-workbench[data-locked="true"]') &&
      !button('Add tile') && !button('Close Composer') && !button('Open in a window') && !button('Maximize pane') &&
      ![...document.querySelectorAll('[role="separator"]')].some(element => visible(element) && element.tabIndex >= 0));

  const expectSavedTab = active => waitFor(async () => {
    const raw = await readFile(join(appData(), 'electron-layout.json'), 'utf8').catch(error => {
      if (error.code === 'ENOENT') return null;
      throw error;
    });
    const layout = raw && JSON.parse(raw);
    return layout?.locked && layout.root.second?.second?.tabs?.includes('composer') &&
      layout.root.second?.first?.active === active && layout.root.second.first.tabs.includes('decisions');
  }, () => `The host did not persist ${active} as the active tab in the locked layout`);

  await clickTab(contents, 'decisions');
  await expectDecisions();
  await expectSavedTab('decisions');
  await clickTab(contents, 'chat');
  await expectWork();
  const geometry = await expectPage(contents, 'a locked rearranged layout with a Chat/Decisions stack', lockedGeometry);
  assert.deepEqual(geometry.tabs, [['chat', 'true'], ['decisions', 'false']]);
  await expectSavedTab('chat');
  const loaded = once(contents, 'did-finish-load');
  contents.reload();
  await loaded;
  assert.equal(contents.getURL(), renderer.href);
  const restored = await expectPage(contents, 'the persisted pane layout after renderer reload', lockedGeometry);
  assert.deepEqual(restored, geometry, 'Reload must restore the tab stack, its selection and the resized split bounds');
  await selectSession(contents, orchard, station, {expected: reply});
  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await clickButton(contents, 'Unlock layout', 'menu');
  await expectPage(contents, 'unlocked edit controls restored', ({button, ready}) => ready(button('Add tile')));
}
