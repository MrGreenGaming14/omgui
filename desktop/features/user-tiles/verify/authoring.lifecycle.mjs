import {ready, tileUI, clickButton, selectSession} from '../../../../tooling/driver/ui.mjs';
import {recover, restore} from './recovery.mjs';
import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {exerciseUserTiles, interceptSessionConsent} from './user-tile.mjs';

export const verify = recover;

export async function run({window, root, electron: {BrowserWindow, dialog}}) {
  const consent = interceptSessionConsent(dialog);
  return restore(window, root, consent, async () => {
    const contents = await ready(window);
    await selectSession(contents, orchard, station);
    await clickButton(contents, 'Arrange layout', {pane: 'chat'});
    await clickButton(contents, 'Split vertically', 'menu');
    await clickButton(contents, 'Composer', 'menu');
    return exerciseUserTiles(window, BrowserWindow, consent, tileUI);
  });
}
