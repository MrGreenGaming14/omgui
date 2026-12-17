import assert from 'node:assert/strict';
import {once} from 'node:events';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {renderer} from '../../../../tooling/driver/isolation.mjs';
import {waitFor, clickButton, expectPage, mouseClick, pressKey, screenshot, selectSession, typeMessage} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames, assertStopped} from '../../../../tooling/driver/fixtures/journal.mjs';
import {orchard, station, steeringTurn} from '../../../../tooling/driver/fixtures/codex.mjs';

async function exerciseSteer(window) {
  const contents = window.webContents;
  await once(contents, 'did-finish-load');
  assert.equal(contents.getURL(), renderer.href);
  window.setContentSize(1280, 800);
  window.focus();
  contents.focus();
  await selectSession(contents, orchard, station);
  assert.deepEqual(await protocolFrames(), [], 'Viewing the seeded conversation must not resume the harness');

  await clickButton(contents, 'Settings', 'nav');
  mouseClick(contents, await expectPage(contents, 'the Steer preference', ({point}) =>
    point([...document.querySelectorAll('dialog[open] button')].find(button => button.textContent.trim() === 'Steer'))));
  pressKey(contents, 'Escape');
  mouseClick(contents, await expectPage(contents, 'the composer with Steer saved as its busy default', ({composer, point}) => {
    const help = composer && document.getElementById(composer.getAttribute('aria-describedby'));
    return help?.textContent.includes('Enter to steer;') && point(composer);
  }));

  await typeMessage(contents, steeringTurn.prompt);
  pressKey(contents, 'Enter');
  await expectPage(contents, 'the active read tool', ({main}, tool) => {
    const status = main.querySelector('.composer-status[data-phase="working"]');
    return status?.innerText.toLowerCase().includes(tool);
  }, steeringTurn.tool);
  await typeMessage(contents, station.prompt);
  pressKey(contents, 'Enter', ['control']);
  await expectPage(contents, 'the follow-up waiting in Queue', ({composer, transcript}, followUp) =>
    composer.value === '' && transcript.querySelector('.queued-bubble')?.innerText.includes(followUp), station.prompt);

  const instruction = `Focus on: ${steeringTurn.focus}`;
  await typeMessage(contents, instruction);
  pressKey(contents, 'Enter');
  const steer = await waitFor(async () => (await protocolFrames()).find(frame => frame.method === 'turn/steer'),
    () => 'Enter did not send a steer to the active turn');
  assert.equal(steer.params.input[0].text, instruction);
  assert.equal((await protocolFrames()).filter(frame => frame.method === 'turn/start').length, 1,
    'Only the original turn may start while the tool runs');
  const release = name => writeFile(join(process.env.OMGUI_SMOKE_ROOT, name), '');
  await release(steeringTurn.releaseTool);

  await expectPage(contents, 'the next model step following the steer while the turn is still running',
    ({composer, hasMessage, main, transcript}, reply, instruction, followUp) => {
      const sent = [...transcript.querySelectorAll('.user-bubble:not(.queued-bubble)')];
      return composer.value === '' && hasMessage(reply) && sent.some(bubble => bubble.innerText.includes(instruction)) &&
        main.querySelector('.composer-status[data-phase="working"]') &&
        transcript.querySelector('.queued-bubble')?.innerText.includes(followUp) &&
        !sent.some(bubble => bubble.innerText.includes(followUp));
    }, steeringTurn.nextReply(steeringTurn.focus), instruction, station.prompt);
  await screenshot(contents, 'steer');
  await release(steeringTurn.releaseTurn);

  await expectPage(contents, 'the queued follow-up answered after the original turn ends',
    ({hasMessage, main, transcript}, reply) => hasMessage(reply) &&
      !transcript.querySelector('.queued-bubble') && !main.querySelector('.composer-status[data-phase="working"]'),
    station.reply);
  const frames = await protocolFrames();
  const timeline = frames.filter(({method, event}) =>
    ['turn/start', 'turn/steer', 'turn/interrupt'].includes(method) || event?.startsWith('watering-'));
  assert.deepEqual(timeline.map(({method, event}) => method ?? event), [
    'turn/start', 'turn/steer', 'watering-tool-completed', 'watering-model-step', 'watering-turn-completed', 'turn/start',
  ]);
  assert.deepEqual(timeline.filter(frame => frame.method === 'turn/start').map(frame => frame.params.input[0].text),
    [steeringTurn.prompt, station.prompt]);
  assert.ok(timeline.slice(2, 5).every(frame => frame.turnId === steer.params.expectedTurnId),
    'Tool completion and the next model step must belong to the steered turn');
  assert.equal(timeline[3].focus, steeringTurn.focus);
}

export async function verify({fixture, journal, open, root}) {
  await fixture();
  await journal();
  await open();
  await assertStopped(root);
}

export async function run({window}) {
  return exerciseSteer(window);
}
