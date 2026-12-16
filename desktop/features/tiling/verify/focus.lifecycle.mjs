import assert from 'node:assert/strict';
import {once} from 'node:events';
import {readFile, writeFile} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {appData, renderer} from '../../../../tooling/driver/isolation.mjs';
import {waitFor, ready, chooseByKeyboard, clickButton, clickTab, evaluate, expectPage, focusWindow, screenshot, resizeBetween} from '../../../../tooling/driver/ui.mjs';
import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';

export const closeWindow = true;

function workspaceFocusGeometry({hasMessage, paneFor, paneRect, visible}, replies) {
  const lower = paneFor('decisions');
  if (!lower || lower !== paneFor('composer') || !visible(lower.querySelector('[aria-label="Pending decisions"]')) ||
      !replies.some(hasMessage)) return null;
  const pane = tile => ({
    id: paneFor(tile).dataset.pane,
    bounds: paneRect(tile),
    tabs: [...paneFor(tile).querySelectorAll('[role="tab"]')].map(tab => [tab.dataset.tile, tab.getAttribute('aria-selected')]),
  });
  return {viewport: [innerWidth, innerHeight], sidebar: pane('sidebar'), chat: pane('chat'), decisions: pane('decisions')};
}

function decisionsKeyboardFocus({tabFor, visible}) {
  const active = document.activeElement;
  const tab = tabFor('decisions');
  const panel = document.getElementById(tab.getAttribute('aria-controls'));
  return {
    decisions: visible(active) && (active === tab || visible(panel) && panel.contains(active)),
    message: active.matches('textarea[aria-label="Message"]'),
    target: active.getAttribute('aria-label') || active.id || active.tagName,
  };
}

async function exerciseWorkspaceFocus(window, checkpoint) {
  const contents = window.webContents;
  const loaded = once(contents, 'did-finish-load');
  window.setContentSize(1280, 800);
  await loaded;
  assert.equal(contents.getURL(), renderer.href);
  const replies = [orchard.reply, station.reply];
  const observeLayout = () => expectPage(contents, 'Chat with its stored history above the visible Decisions stack',
    workspaceFocusGeometry, replies);
  const layoutPath = join(appData(), 'electron-layout.json');
  if (process.argv.includes('--workspace-focus-relaunch')) {
    const before = JSON.parse(await readFile(checkpoint, 'utf8'));
    const geometry = await observeLayout();
    assert.deepEqual(geometry, before.geometry, 'Relaunch must restore the viewport, pane bounds, tab order and selection');
    await evaluate(contents, () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    const focus = await evaluate(contents, decisionsKeyboardFocus);
    await screenshot(contents, 'workspace-focus-relaunch');
    assert.ok(!focus.message, 'Chat Message must not autofocus when the saved pane is Decisions');
    assert.ok(focus.decisions, `Relaunch must focus the selected Decisions tab or its content, not ${focus.target}`);
    assert.deepEqual(JSON.parse(await readFile(layoutPath, 'utf8')), before.layout, 'Relaunch must retain the saved layout and pane focus');
    return;
  }

  await expectPage(contents, 'fresh workspace startup with keyboard focus on Chat Message',
    ({composer, hasMessage, paneFor, ready}, replies) => innerWidth === 1280 && innerHeight === 800 &&
      replies.some(hasMessage) && ready(composer) && paneFor('chat')?.contains(composer) && document.activeElement === composer, replies);
  await focusWindow(window);
  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await clickButton(contents, 'Split vertically', 'menu');
  await clickButton(contents, 'Decisions', 'menu');
  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Composer', 'menu');
  await clickButton(contents, 'Arrange layout', {pane: 'decisions'});
  await chooseByKeyboard(contents, 'Move tile here');
  await chooseByKeyboard(contents, 'Composer');
  const heightBefore = await expectPage(contents, 'Composer selected in the new stack below Chat', ({paneFor, paneRect, tabFor}) => {
    const chat = paneRect('chat');
    const lower = paneRect('decisions');
    return chat && lower && chat.bottom <= lower.top + 1 && Math.abs(chat.left - lower.left) <= 1 &&
      paneFor('decisions') === paneFor('composer') && tabFor('composer').getAttribute('aria-selected') === 'true' && chat.height;
  });
  await resizeBetween(contents, 'chat', 'decisions', {x: 0, y: 56});
  await expectPage(contents, 'a taller Chat pane after resizing the divider',
    ({paneRect}, height) => paneRect('chat')?.height > height + 30, heightBefore);
  await clickTab(contents, 'chat');
  await clickTab(contents, 'decisions');
  const geometry = await observeLayout();
  assert.deepEqual(geometry.sidebar.tabs, [['sidebar', 'true']]);
  assert.deepEqual(geometry.chat.tabs, [['chat', 'true']]);
  assert.deepEqual(geometry.decisions.tabs, [['decisions', 'true'], ['composer', 'false']]);
  const chatHeight = geometry.chat.bounds.height;
  const stackHeight = chatHeight + geometry.decisions.bounds.height;
  const matchesPane = (pane, {id, tabs}) => pane?.id === id && pane.tabs?.length === tabs.length &&
    tabs.every(([tile, selected], index) => pane.tabs[index] === tile && (pane.active === tile) === (selected === 'true'));

  let saved;
  const layout = await waitFor(async () => {
    const raw = await readFile(layoutPath, 'utf8').catch(error => {
      if (error.code === 'ENOENT') return null;
      throw error;
    });
    saved = raw && JSON.parse(raw);
    const stack = saved?.root.second;
    return saved?.focus === geometry.decisions.id && matchesPane(saved.root.first, geometry.sidebar) &&
      matchesPane(stack?.first, geometry.chat) && matchesPane(stack?.second, geometry.decisions) &&
      Math.abs(stack.ratio * stackHeight - chatHeight) <= 1 && saved;
  }, () => `The host did not save the resized layout with Decisions focused: ${JSON.stringify(saved)}`);
  const focus = await evaluate(contents, decisionsKeyboardFocus);
  assert.ok(focus.decisions, `Decisions must have keyboard focus before closing the window, not ${focus.target}`);
  await screenshot(contents, 'workspace-focus-before');
  await writeFile(checkpoint, JSON.stringify({geometry, layout}));
}

export async function verify({fixture, journal, open}) {
  await fixture();
  await journal();
  await open();
  await open({flags: ['--workspace-focus-relaunch'], timeout: 12_000});
}

export async function run({window, root}) {
  return exerciseWorkspaceFocus(window, join(root, 'workspace-focus.json'));
}
