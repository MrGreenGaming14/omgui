import assert from 'node:assert/strict';
import {appData} from '../../../../tooling/driver/isolation.mjs';
import {ready, tileUI, selectSession, typeMessage} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {exerciseThemeFallback} from './theme.mjs';

export async function verify({fixture, journal, open, root}) {
  await fixture();
  await journal();
  await open();
  assert.deepEqual(await protocolFrames(root), [], 'Theme fallback and reselection must not launch a harness');
}

export async function run({window}) {
  const contents = await ready(window);
  await selectSession(contents, orchard, station);
  const draft = 'Keep this unsent draft through theme fallback';
  await typeMessage(contents, draft);
  return exerciseThemeFallback(window, appData(), draft, tileUI);
}
