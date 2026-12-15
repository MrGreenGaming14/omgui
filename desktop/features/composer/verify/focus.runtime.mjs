import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {clickButton, expectPage, pressKey, selectSession} from '../../../../tooling/driver/ui.mjs';

export const group = 'saved-sessions';

export async function run({window: {webContents: contents}}) {
  await selectSession(contents, orchard, station);
  await clickButton(contents, 'Model: Offline Smoke', 'main');
  await expectPage(contents, 'keyboard focus in the model field', () => document.activeElement.matches('input[name="model"]'));
  pressKey(contents, 'Escape');
  await expectPage(contents, 'focus back on the model button after Escape', ({button, main}) =>
    document.activeElement === button('Model: Offline Smoke', main));
  await selectSession(contents, station, orchard);
}
