import assert from 'node:assert/strict';
import {ready, tileUI, selectSession} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {exerciseAppearance} from './appearance.mjs';

export async function verify({fixture, journal, open, root}) {
  await fixture();
  await journal();
  await open();
  await open({flags: ['--appearance-relaunch']});
  assert.deepEqual(await protocolFrames(root), [], 'Opening Appearance and saved chats must not launch a harness');
}

export async function run({window}) {
  const contents = await ready(window);
  await selectSession(contents, orchard, station);
  return exerciseAppearance(contents, orchard, process.argv.includes('--appearance-relaunch'), tileUI);
}
