import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {selectSession, viewport} from '../../../../tooling/driver/ui.mjs';

export const group = 'saved-sessions';

export async function run({window}) {
  await selectSession(window.webContents, orchard, station);
  await viewport(window, 1280, 800, false);
  await selectSession(window.webContents, station, orchard);
  await selectSession(window.webContents, orchard, station);
}
