import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {focusButtonByKeyboard, press, selectSession} from '../../../../tooling/driver/ui.mjs';

export const group = 'saved-sessions';

export async function run({window: {webContents: contents}}) {
  await selectSession(contents, orchard, station);
  await focusButtonByKeyboard(contents, 'Model: Offline Smoke', 'main');
  await press(contents, 'Tab', {in: ({button, main}) => button('Model: Offline Smoke', main),
    until: ({button, main}) => document.activeElement !== button('Model: Offline Smoke', main) && main.contains(document.activeElement)});
  await selectSession(contents, station, orchard);
}
