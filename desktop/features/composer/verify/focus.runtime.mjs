import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {clickButton, expectPage, press, selectSession} from '../../../../tooling/driver/ui.mjs';

export const group = 'saved-sessions';

export async function run({window: {webContents: contents}}) {
  await selectSession(contents, orchard, station);
  await clickButton(contents, 'Model: Offline Smoke', 'main');
  await expectPage(contents, 'keyboard focus in the model field', () => document.activeElement.matches('input[name="model"]'));
  await press(contents, 'Escape', {in: () => document.querySelector('input[name="model"]')});
  await expectPage(contents, 'focus back on the model button after Escape', ({button, main}) =>
    document.activeElement === button('Model: Offline Smoke', main));
  await selectSession(contents, station, orchard);
}
