import assert from 'node:assert/strict';
import {join} from 'node:path';
import {waitFor, ready, chooseByKeyboard, clickButton, clickTab, expectPage, mouseClick, pressKey, screenshot, selectSession, focusButtonByKeyboard} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {exerciseLocalImages, localImageTurn, seedLocalImages} from './image.mjs';

export async function seedOrchard({native, data, orchardId, root, expectReply}) {
  const images = await seedLocalImages(join(root, 'orchard'));
  await native.send(data, orchardId, localImageTurn.prompt);
  await expectReply(orchardId, localImageTurn.heading, false);
  await native.send(data, orchardId, '', images);
  await waitFor(async () => {
    const {working, messages} = JSON.parse(await native.transcript(data, orchardId));
    return !working && messages.some(message => message.role === 'user' && message.images?.[0]?.key);
  }, () => 'Native transcript did not retain the sent PNG');
}

export async function verify({fixture, journal, open, root}) {
  await fixture();
  await journal();
  await open();
  assert.deepEqual(await protocolFrames(root), [], 'Inspecting saved local images must not launch or contact a harness');
}

export async function run({window, root, electron: {BrowserWindow, nativeTheme}}) {
  const contents = await ready(window);
  await selectSession(contents, orchard, station, {expected: localImageTurn.heading});
  return exerciseLocalImages(contents, join(root, 'orchard'), theme => { nativeTheme.themeSource = theme; }, {
    clickButton, clickTab, chooseByKeyboard, expectPage, focusButtonByKeyboard, mouseClick, pressKey, screenshot,
    resize: (w, h) => window.setContentSize(w, h),
    async detachSidebar() {
      await clickButton(contents, 'Open in a window', {pane: 'sidebar'});
      const detached = await waitFor(() => BrowserWindow.getAllWindows().find(candidate => candidate !== window),
        () => 'Sidebar did not open in a native Electron window');
      detached.focus();
      detached.webContents.focus();
      return detached.webContents;
    },
  });
}
