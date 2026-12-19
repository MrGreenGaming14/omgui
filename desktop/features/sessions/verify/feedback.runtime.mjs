import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {addon, appData, require} from '../../../../tooling/driver/isolation.mjs';
import {ready, chooseByKeyboard, click, clickButton, evaluate, expectPage, press, screenshot, selectSession, typeMessage} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames, assertStopped} from '../../../../tooling/driver/fixtures/journal.mjs';
import {feedbackTurn, orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';

async function exerciseFeedback(window) {
  const contents = await ready(window);
  await selectSession(contents, station, orchard);
  await typeMessage(contents, feedbackTurn);
  const statusIncludes = (page, term) =>
    page.main.querySelector('.composer-status')?.innerText.toLowerCase().includes(term);
  const advance = name => writeFile(join(process.env.OMGUI_SMOKE_ROOT, name), '');
  await press(contents, 'Enter', {in: ({composer}) => composer, until: statusIncludes, untilArgs: ['thinking']});
  assert.ok(!await evaluate(contents, ({main}) => main.querySelector('.conversation-composer')?.innerText.includes('Message accepted by the session.')));
  await screenshot(contents, 'thinking');
  await advance('read-timetable');
  await expectPage(contents, 'the running tool at the composer', statusIncludes, 'read');
  await typeMessage(contents, 'Skip this follow-up');
  await press(contents, 'Enter', {in: ({composer}) => composer,
    until: ({button, transcript, ready}) => ready(button('Cancel queued message', transcript))});
  await chooseByKeyboard(contents, 'Cancel queued message', 'transcript', {
    until: ({composer, transcript}) =>
      !transcript.querySelector('.queued-bubble') && !composer.value,
  });
  await click(contents, 'composer ready for another follow-up', ({composer}) => composer, {until: ({composer}) => document.activeElement === composer});
  await typeMessage(contents, 'Compare the weekdays');
  const {clipboard, ClipboardItem, nativeImage} = require('electron');
  const png = nativeImage.createFromBitmap(Buffer.from([0, 0, 255, 255]), {width: 1, height: 1}).toPNG();
  await clipboard.write([new ClipboardItem({'image/png': new Blob([png], {type: 'image/png'})})]);
  await press(contents, 'V', {in: ({composer}) => composer, modifiers: ['control'],
    until: ({composer, main}) =>
      composer.value.includes('[Image #1]') && !!main.querySelector('.composer-images'),
  });
  await press(contents, 'Enter', {in: ({composer}) => composer,
    until: ({transcript}) =>
      transcript.querySelector('.queued-bubble')?.innerText.includes('Compare the weekdays') &&
      transcript.querySelector('.queued-bubble canvas')?.width === 1,
  });
  await typeMessage(contents, 'Keep this note too');
  await chooseByKeyboard(contents, 'Edit queued message', 'transcript', {
    until: ({composer, main, transcript}) =>
      !transcript.querySelector('.queued-bubble') && composer.value.includes('Compare the weekdays') &&
      composer.value.includes('[Image #1]') && !!main.querySelector('.composer-images') && composer.value.includes('Keep this note too'),
  });
  await clickButton(contents, 'Follow up', undefined, {
    until: ({transcript}, prompt) =>
      transcript.querySelector('.queued-bubble')?.innerText.includes(prompt),
    untilArgs: [station.prompt],
  });
  await chooseByKeyboard(contents, 'Cancel queued message', 'transcript', {
    until: ({composer, transcript}) =>
      !transcript.querySelector('.queued-bubble') && composer.value.includes('Keep this note too') &&
      !composer.value.includes('Sent') && document.body.innerText.includes('The queued message was withdrawn.'),
  });
  await screenshot(contents, 'button-withdrawn');
  await clickButton(contents, 'Dismiss notification', undefined, {
    until: () =>
      !document.body.innerText.includes('The queued message was withdrawn.'),
  });
  await click(contents, 'editable restored draft', ({composer}) => composer, {until: ({composer}) => document.activeElement === composer});
  await press(contents, 'A', {in: ({composer}) => composer, modifiers: ['control'],
    until: ({composer}) => composer.selectionStart === 0 && composer.selectionEnd === composer.value.length});
  await typeMessage(contents, orchard.prompt);
  await press(contents, 'Enter', {in: ({composer}) => composer,
    until: ({composer, main, transcript}, prompt) => {
      const bubble = transcript.querySelector('.queued-bubble');
      const sent = transcript.querySelector('.user-bubble:not(.queued-bubble)');
      return !composer.value && bubble && getComputedStyle(bubble).outlineStyle === 'dashed' &&
        sent && bubble.getBoundingClientRect().right < sent.getBoundingClientRect().right &&
        bubble.innerText.includes('Queued') && bubble.innerText.includes(prompt) &&
        /read/i.test(main.querySelector('.composer-status')?.innerText);
    },
    untilArgs: [orchard.prompt],
  });
  await screenshot(contents, 'queued');
  await advance('retry-provider');
  await expectPage(contents, 'provider retry at the composer', statusIncludes, 'retry');
  await screenshot(contents, 'retry');
  await advance('exit-harness');
  await expectPage(contents, 'the exit cause and undelivered queue, without a stale activity spinner', ({main, hasMessage}) =>
    /exit[^\n]*23/i.test(main.innerText) && hasMessage('One queued message was not sent') &&
    !main.querySelector('.queued-bubble, .composer-status[data-phase="working"]'));
  await screenshot(contents, 'disconnect');
  await expectPage(contents, 'the undispatched follow-up returned to its composer', ({composer}, prompt) =>
    composer.value === prompt, orchard.prompt);
  await clickButton(contents, 'Send', 'main', {
    until: ({composer, main}, prompt) => {
      const frame = composer.closest('.conversation-composer');
      const alerts = [...main.querySelectorAll('.composer-area .action-error')];
      return composer.value === prompt && alerts.some(alert => /message not sent\.[^\n]*reconnect/i.test(alert.textContent)) &&
        alerts.every(alert => alert.getBoundingClientRect().bottom <= frame.getBoundingClientRect().top);
    },
    untilArgs: [orchard.prompt],
  });
  await screenshot(contents, 'send-error');
  assert.equal((await protocolFrames()).filter(frame => frame.method === 'thread/resume').length, 1,
    'Sending while disconnected must not resume the harness');
  await clickButton(contents, 'Reconnect', 'main', {
    until: ({button, composer, main, ready, sessionPicker}, prompt) =>
      composer.value === prompt && !button('Reconnect', main) && !main.innerText.includes('Session disconnected:') &&
      !button('Reconnecting…', main) && ready(sessionPicker('Chat mode')) && ready(button('Send', main)),
    untilArgs: [orchard.prompt],
  });
  assert.equal((await protocolFrames()).filter(frame => frame.method === 'turn/start').length, 1,
    'Reconnecting must not send the restored draft');
  await clickButton(contents, 'Send', 'main', {
    until: ({hasMessage}, reply) => hasMessage(reply),
    untilArgs: [orchard.reply],
  });
  const turns = (await protocolFrames()).filter(frame => frame.method === 'turn/start');
  assert.deepEqual(turns.map(frame => frame.params.input[0].text), [feedbackTurn, orchard.prompt],
    'Recovery must not silently replay an uncertain send or the lost follow-up');
  await clickButton(contents, 'Follow up', undefined, {
    until: ({composer, nav, button}, title) =>
      composer.value === 'Sent' && !!button(title, nav.querySelector('section[aria-label="Recents"]')),
    untilArgs: [station.prompt],
  });
  await screenshot(contents, 'button-dispatched');
}

export async function verify({fixture, journal, open, env, root}) {
  await fixture();
  await journal();
  const native = addon();
  const data = appData(env);
  await native.profilesSaveBar(data, JSON.stringify({kind: 'add', id: 'delivery', place: 'topbar'}));
  await native.profilesSaveButton(data, JSON.stringify({
    previousId: null, bars: ['delivery'],
    button: {id: 'follow', label: 'Follow up', icon: null, tooltip: null, keys: null, iconOnly: false,
      actions: [{kind: 'prompt', value: station.prompt}, {kind: 'command', value: 'sidebar.pin'},
        {kind: 'command', value: 'sidebar.pin'}, {kind: 'insert', value: 'Sent'}], legacy: null},
  }));
  await native.shutdown(data);
  await open();
  await assertStopped(root, true);
}

export async function run({window}) {
  return exerciseFeedback(window);
}
