import assert from 'node:assert/strict';
import {ready, tileUI, clickButton, selectSession} from '../../../../tooling/driver/ui.mjs';
import {recover, restore} from './recovery.mjs';
import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {exerciseUserTiles} from './user-tile.mjs';

import {interceptMessageBoxes} from '../../../../tooling/driver/message-boxes.mjs';

export const verify = recover;

export async function run({window, root, electron: {BrowserWindow, dialog}}) {
  const consent = interceptMessageBoxes(dialog);
  return restore(window, root, consent, async () => {
    const contents = await ready(window);
    const policy = await contents.executeJavaScript(`(() => {
      try { return Function("return 1")(); } catch (error) { return error.message; }
    })()`);
    assert.match(policy, /Content Security Policy|unsafe-eval/i);
    await selectSession(contents, orchard, station);
    await clickButton(contents, 'Arrange layout', {pane: 'chat'});
    await clickButton(contents, 'Split vertically', 'menu');
    await clickButton(contents, 'Composer', 'menu');
    return exerciseUserTiles(window, BrowserWindow, consent, tileUI);
  }).finally(consent.restore);
}
