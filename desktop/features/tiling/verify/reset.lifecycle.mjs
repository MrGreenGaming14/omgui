import assert from 'node:assert/strict';
import {readFile, writeFile} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {ready, readyWorkbench, chooseByKeyboard, clickButton, clickTab, evaluate, expectPage, press, screenshot, resizeBetween} from '../../../../tooling/driver/ui.mjs';

function resetReplayGeometry({nav, paneRect, visible}, customized) {
  const workbench = document.querySelector('.tile-workbench[data-compact="false"]');
  if (!workbench || innerWidth !== 1280 || innerHeight !== 800 || !visible(nav)) return null;
  const panes = [...workbench.querySelectorAll('[data-pane]')].filter(visible).map(pane => ({
    tabs: [...pane.querySelectorAll('.tile-bar [role="tab"]')].map(tab => [
      tab.dataset.tile, tab.getAttribute('aria-selected') === 'true',
    ]),
    bounds: paneRect(pane.dataset.activeTile),
  }));
  const tabs = [[['sidebar', true]], [['chat', true]]];
  if (customized) tabs.push([['decisions', true], ['composer', false]]);
  if (JSON.stringify(panes.map(pane => pane.tabs)) !== JSON.stringify(tabs)) return null;

  const [sidebar, chat, bottom] = panes;
  if (sidebar.bounds.right > chat.bounds.left + 1) return null;
  if (customized && (chat.bounds.bottom > bottom.bounds.top + 1 ||
      Math.abs(chat.bounds.left - bottom.bounds.left) > 1 ||
      !visible(document.querySelector('[aria-label="Pending decisions"]')))) return null;
  return panes;
}

async function exerciseWorkbenchReset(window, phase) {
  const contents = await readyWorkbench(window);
  const checkpoint = join(process.env.OMGUI_SMOKE_ROOT, 'workbench-reset-smoke.json');
  const geometry = (description, customized) => expectPage(contents, description, resetReplayGeometry, customized);
  const defaults = () => geometry('the default Sidebar and Chat panes', false);
  const custom = () => geometry('the resized workspace with Decisions selected above its Composer content tab', true);

  if (phase === 'arrange') {
    const initial = await defaults();
    for (const tile of ['Notes', 'Composer']) {
      await clickButton(contents, 'Add tile', {pane: 'chat'});
      await clickButton(contents, tile, 'menu');
    }
    await clickButton(contents, 'Arrange layout', {pane: 'chat'});
    await clickButton(contents, 'Split vertically', 'menu');
    await clickButton(contents, 'Decisions', 'menu');
    const before = await expectPage(contents, 'a Decisions pane below Chat', ({paneRect}) => {
      const chat = paneRect('chat');
      const decisions = paneRect('decisions');
      return chat && decisions && chat.bottom <= decisions.top + 1 && chat.height;
    });
    await resizeBetween(contents, 'chat', 'decisions', {x: 0, y: 56});
    await expectPage(contents, 'the divider drag to resize the Chat pane', ({paneRect}, height) =>
      paneRect('chat')?.height > height + 30, before);
    await clickButton(contents, 'Arrange layout', {pane: 'decisions'});
    await chooseByKeyboard(contents, 'Move tile here');
    await chooseByKeyboard(contents, 'Composer');
    await clickButton(contents, 'Close Notes', {pane: 'chat'});
    await clickTab(contents, 'decisions');
    const customized = await custom();
    assert.ok(customized[1].bounds.height > before + 30, 'The customized layout must retain the dragged divider');
    await screenshot(contents, 'reset-custom');
    await writeFile(checkpoint, JSON.stringify({initial, customized}));
    return;
  }

  const {initial, customized} = JSON.parse(await readFile(checkpoint, 'utf8'));
  if (phase === 'relaunch') {
    assert.deepEqual(await defaults(), initial, 'Relaunch after confirmation must show the original default geometry');
    await screenshot(contents, 'reset-default');
    return;
  }

  assert.deepEqual(await custom(), customized, `Relaunch before ${phase} must restore the exact customized arrangement`);
  const expectDialog = () => expectPage(contents, 'the Reset layout? dialog with initial focus on Cancel',
    ({button, menu, ready, resetDialog, visible}) => !menu && visible(resetDialog) &&
      ready(button('Reset layout', resetDialog)) && document.activeElement === button('Cancel', resetDialog));
  const openReset = async () => {
    await clickButton(contents, 'Arrange layout', {pane: 'decisions'});
    await clickButton(contents, 'Reset layout', 'menu');
    await expectDialog();
  };
  const expectDismissal = () => expectPage(contents, 'the confirmation dismissed',
    ({resetDialog, visible}) => !visible(resetDialog));
  const expectArrangeFocus = () => expectPage(contents, 'focus returned to the Decisions Arrange button',
    ({button, paneFor}) => document.activeElement === button('Arrange layout', paneFor('decisions')));
  await openReset();
  if (phase === 'cancel') {
    if (process.env.OMGUI_SCREENSHOT) {
      await evaluate(contents, async ({resetDialog}) => {
        await Promise.all(resetDialog.getAnimations().map(animation => animation.finished));
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      });
      await screenshot(contents, 'reset-dialog');
    }
    await clickButton(contents, 'Cancel', 'resetDialog');
    await expectDismissal();
    await expectArrangeFocus();
    assert.deepEqual(await custom(), customized, 'Cancel must preserve the panes, tabs, selection and divider');

    await openReset();
    const cancel = ({button, resetDialog}) => button('Cancel', resetDialog);
    await press(contents, 'B', {in: cancel, modifiers: ['control']});
    await expectDialog();
    await press(contents, 'Escape', {in: cancel});
    await expectDismissal();
    await expectArrangeFocus();
    assert.deepEqual(await custom(), customized, 'Escape must preserve the panes, tabs, selection and divider');
  } else {
    assert.equal(phase, 'confirm');
    await clickButton(contents, 'Reset layout', 'resetDialog');
    await expectDismissal();
    await expectPage(contents, 'focus on the default Chat tab after confirmation', ({tabFor}) =>
      document.activeElement === tabFor('chat') && !!tabFor('chat')?.closest('[data-focused="true"]'));
    assert.deepEqual(await defaults(), initial, 'Explicit confirmation must restore the original default geometry');
  }
}

export async function verify({open, env, electron, root}) {
  const layout = join(env.XDG_DATA_HOME, 'omgui', 'electron-layout.json');
  const snapshot = async () => {
    const {focus, ...arrangement} = JSON.parse(await readFile(layout, 'utf8'));
    return arrangement;
  };
  const run = phase => {
    env.OMGUI_SMOKE_RESET_PHASE = phase;
    return open({timeout: 20_000});
  };

  await run('arrange');
  const customized = await snapshot();
  await run('cancel');
  assert.deepEqual(await snapshot(), customized, 'Cancel and Escape must leave the saved arrangement unchanged after quit');

  await run('confirm');
  const reset = await snapshot();
  const {root: layoutRoot} = reset;
  assert.deepEqual(
    [layoutRoot.axis, layoutRoot.first.tabs, layoutRoot.first.active, layoutRoot.second.tabs, layoutRoot.second.active],
    ['row', ['sidebar'], 'sidebar', ['chat'], 'chat'],
    'Confirmed reset must write the default layout, not merely fall back to it on launch',
  );
  await run('relaunch');
  assert.deepEqual(await snapshot(), reset, 'Relaunch must keep the saved default arrangement');
}

export async function run({window}) {
  return exerciseWorkbenchReset(window, process.env.OMGUI_SMOKE_RESET_PHASE);
}
