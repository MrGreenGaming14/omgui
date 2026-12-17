import assert from 'node:assert/strict';
import {activityTurn, orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {assertStopped} from '../../../../tooling/driver/fixtures/journal.mjs';
import {expectPage, press, ready, selectSession, typeMessage} from '../../../../tooling/driver/ui.mjs';

export async function verify({root, fixture, journal, open}) {
  await fixture();
  await journal();
  await open();
  const frames = await assertStopped(root);
  const prompts = frames.filter(frame => frame.method === 'turn/start').map(frame => frame.params.input[0].text);
  assert.deepEqual(prompts, [activityTurn.prompt], 'Enter should submit exactly once');
}

export async function run({window}) {
  const contents = await ready(window);
  await selectSession(contents, orchard, station);
  await typeMessage(contents, activityTurn.prompt);
  await press(contents, 'Enter', {in: ({composer}) => composer});
  await expectPage(contents, 'one reply, a cleared composer and keyboard focus after submission',
    ({composer, ready, transcript, hasMessage}, {prompt, reply}) => ready(composer) && composer.value === '' &&
      document.activeElement === composer && hasMessage(prompt) && transcript.innerText.split(reply).length === 2, activityTurn);
}
