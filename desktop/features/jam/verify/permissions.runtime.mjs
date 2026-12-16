import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import {clickButton, clickTab, expectPage, mouseClick, pressKey, screenshot, focusButtonByKeyboard} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {selectOrchard, prepareOrchard} from '../../projects/verify/orchard.mjs';
import {protocolLog} from '../../../../tooling/driver/fixtures/codex.mjs';
import {exerciseJam} from './jam.mjs';

export async function verify({fixture, journal, open, env, root}) {
  await fixture();
  await journal();
  await prepareOrchard(env, root);
  await writeFile(protocolLog(root), '');
  await open();
  assert.deepEqual(await protocolFrames(root), [], 'Local Jam programs must not contact a harness');
}

export async function run({window}) {
  await selectOrchard(window);
  return exerciseJam(window, {
    clickButton, clickTab, expectPage, focusButtonByKeyboard, mouseClick, pressKey, screenshot,
  });
}
