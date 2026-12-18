import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {ready, tileUI, click, clickButton, expectPage, hover, press, type, screenshot, selectSession, typeMessage, viewport} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {exerciseTiling} from '../../tiling/verify/api.ts';
import {exerciseUserTiles, recover, restore} from '../../user-tiles/verify/api.ts';
import {interceptMessageBoxes} from '../../../../tooling/driver/message-boxes.mjs';
import {activityTurn, approvalId, approvalTurn, queuedSurvey, interruptTurn, orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';

export const verify = recover;

async function exercise(window, BrowserWindow, consent) {
  const contents = await ready(window);

  await selectSession(contents, orchard, station);
  await viewport(window, 1280, 800, false);
  await expectPage(contents, 'the saved model named in the composer without an inline ID field', ({button, main, ready, visible}) =>
    ready(button('Model: Offline Smoke', main)) && !visible(document.querySelector('input[name="model"]')) && !button('Set model'));
  const modelInput = () => document.querySelector('input[name="model"]');
  const modelFocused = () => document.activeElement.matches('input[name="model"]');
  await clickButton(contents, 'Model: Offline Smoke', 'main', {until: modelFocused});
  await press(contents, 'Escape', {in: modelInput, until: ({button, main, visible}) =>
    document.activeElement === button('Model: Offline Smoke', main) && !visible(document.querySelector('input[name="model"]'))});
  await press(contents, 'Enter', {in: ({button, main}) => button('Model: Offline Smoke', main), until: modelFocused});
  await type(contents, 'model ID', modelInput, 'offline-alternate');
  await press(contents, 'Enter', {in: modelInput,
    until: ({button, main, ready, visible}) =>
      ready(button('Model: Offline Alternate', main)) && !visible(document.querySelector('input[name="model"]')),
  });
  await clickButton(contents, 'Model: Offline Alternate', 'main');
  await clickButton(contents, 'Undo change', undefined, {
    until: ({button, main, ready}) => ready(button('Model: Offline Smoke', main)),
  });
  async function clickStationAction(action, result) {
    const row = await expectPage(contents, 'the station session row', ({button, nav, point}, title) => {
      const toggle = button(`Session actions: ${title}`, nav);
      if (point(toggle)) return toggle.getAttribute('aria-expanded') === 'true' ? 'expanded' : 'collapsed';
      return point(button(title, nav)) && 'hover';
    }, station.prompt);
    const options = {until: ({button, nav}, label) => !!button(label, nav), untilArgs: [`${action}: ${station.prompt}`]};
    if (row === 'collapsed') await clickButton(contents, `Session actions: ${station.prompt}`, 'nav', options);
    if (row === 'hover') await hover(contents, 'station session', ({button, nav}, title) => button(title, nav),
      {...options, args: [station.prompt]});
    await clickButton(contents, `${action}: ${station.prompt}`, 'nav', result);
  }
  await clickStationAction('Pin session', {
    until: ({button, headingIs, nav}, pinned, active) =>
        headingIs(active) && !!button(pinned, nav.querySelector('section[aria-label="Pinned"]')),
    untilArgs: [station.prompt, orchard.prompt],
  });
  await clickStationAction('Unpin session', {
    until: ({button, nav}, title) =>
      !!button(title, nav.querySelector('section[aria-label="Recents"]')),
    untilArgs: [station.prompt],
  });
  await clickStationAction('Delete session', {
    until: ({button, point}) =>
      point(button('Cancel', document.querySelector('dialog[open][aria-label="Delete session"]'))),
  });
  await clickButton(contents, 'Cancel', undefined, {
    until: ({button, nav}, title) =>
      !document.querySelector('dialog[open][aria-label="Delete session"]') && !!button(title, nav),
    untilArgs: [station.prompt],
  });
  for (const title of ['Usage', 'Updates', 'Configs', 'Settings']) {
    await clickButton(contents, title === 'Usage' ? 'Details' : title, 'nav', {
      until: ({button, point}, title) => {
        const panel = document.querySelector(`dialog[open][aria-label="${title}"]`);
        return panel && point(button('Close', panel));
      },
      untilArgs: [title],
    });
    await press(contents, 'Escape', {in: (_, title) => document.querySelector(`dialog[open][aria-label="${title}"]`)
      ?.contains(document.activeElement) && document.activeElement, args: [title],
      until: (_page, title) =>
        !document.querySelector(`dialog[open][aria-label="${title}"]`),
      untilArgs: [title],
    });
  }
  await selectSession(contents, station, orchard);
  assert.deepEqual(await protocolFrames(), [], 'Reading stored transcripts must not launch a harness');

  await typeMessage(contents, interruptTurn.prompt, {
    until: ({button, main, ready}) => ready(button('Send', main)),
  });
  await press(contents, 'Enter', {in: ({composer}) => composer,
    until: ({button, hasMessage, main, ready}, prompt, reply) =>
      hasMessage(prompt) && hasMessage(reply) && ready(button('Interrupt', main)),
    untilArgs: [interruptTurn.prompt, interruptTurn.reply],
  });
  await expectPage(contents, 'a focused working composer offering Escape to interrupt', ({composer, main, visible}) =>
    composer === document.activeElement && composer.getAttribute('aria-keyshortcuts')?.split(' ').includes('Escape') &&
    visible(main.querySelector('.conversation-composer .composer-status[data-phase="working"]')));
  await press(contents, 'Escape', {in: ({composer}) => composer,
    until: ({button, composer, hasMessage, main, ready, visible}, reply) =>
      hasMessage(reply) && ready(composer) && !button('Interrupt', main) &&
      [...main.querySelectorAll('[role="status"]')].some(status => visible(status) && status.textContent.trim() === 'Interrupted'),
    untilArgs: [interruptTurn.reply],
  });
  const interrupted = await protocolFrames();
  const stationResume = interrupted.find(frame => frame.method === 'thread/resume');
  assert.equal(stationResume?.params.cwd, join(process.env.OMGUI_SMOKE_ROOT, 'station'));
  assert.equal(interrupted.find(frame => frame.method === 'turn/start')?.params.input[0].text, interruptTurn.prompt);
  assert.equal(interrupted.find(frame => frame.method === 'turn/interrupt')?.params.threadId, stationResume.params.threadId);

  await typeMessage(contents, queuedSurvey.prompt);
  await clickButton(contents, 'Send', 'main', {
    until: ({button, hasMessage, nav}, title, reply) =>
      hasMessage(reply) && !!button(title, nav)?.closest('.session-entry')?.querySelector('[aria-label="Running"]'),
    untilArgs: [station.prompt, queuedSurvey.reply],
  });
  await typeMessage(contents, station.prompt);
  await screenshot(contents, 'busy-queue');
  await press(contents, 'Enter', {in: ({composer}) => composer,
    until: ({button, composer, main, ready, transcript}, prompt) =>
      composer.value === '' && ready(button('Interrupt', main)) && transcript.querySelector('.queued-bubble')?.innerText.includes(prompt) &&
      !main.querySelector('.conversation-composer')?.innerText.includes('Message queued for delivery.'),
    untilArgs: [station.prompt],
  });
  await clickButton(contents, 'Settings', 'nav');
  await click(contents, 'Steer setting', () => [...document.querySelectorAll('dialog[open] button')].find(b => b.textContent.trim() === 'Steer'), {
    until: ({composer}) => composer?.placeholder === 'Steer a message…',
  });
  await screenshot(contents, 'busy-settings');
  await press(contents, 'Escape', {in: ({settings}) => settings?.contains(document.activeElement) && document.activeElement,
    until: ({settings}) => !settings});
  await click(contents, 'composer after settings', ({composer}) => composer, {until: ({composer}) => document.activeElement === composer});
  await typeMessage(contents, activityTurn.prompt, {
    until: ({button, main, ready}) => ready(button('Steer', main)),
  });
  await press(contents, 'Enter', {in: ({composer}) => composer, modifiers: ['control'],
    until: ({composer, transcript}, followup, later) => {
        const rows = [...transcript.querySelectorAll('.queued-bubble')];
        return !composer.value && rows.length === 2 && rows[0].innerText.includes(followup) && rows[1].innerText.includes(later);
      },
    untilArgs: [station.prompt, activityTurn.prompt],
  });
  await screenshot(contents, 'running');
  await selectSession(contents, orchard, station);
  await writeFile(join(process.env.OMGUI_SMOKE_ROOT, queuedSurvey.release), '');
  await expectPage(contents, 'a completed background session marked done', ({button, nav}, title) =>
    !!button(title, nav)?.closest('.session-entry')?.querySelector('[aria-label="Done"]'), station.prompt);
  await screenshot(contents, 'done');
  await selectSession(contents, station, orchard, {expected: queuedSurvey.finished,
    until: ({hasMessage}, reply) => hasMessage(reply),
    untilArgs: [activityTurn.reply],
  });
  const queuedTurns = (await protocolFrames()).filter(frame => frame.method === 'turn/start').map(frame => frame.params.input[0].text);
  assert.deepEqual(queuedTurns.slice(-3), [queuedSurvey.prompt, station.prompt, activityTurn.prompt]);
  await expectPage(contents, 'opening the station chat clears its done indicator', ({button, nav}, title) =>
    !button(title, nav)?.closest('.session-entry')?.querySelector('[aria-label="Done"]'), station.prompt);

  await expectPage(contents, 'a live model picker populated by Codex',
    ({ready, sessionPicker}) => ready(sessionPicker('Model')));

  await clickButton(contents, 'New session', 'nav', {
    until: ({button, composer, harness, hasMessage, headingIs, main, ready}, oldReply) =>
        headingIs('New session') && ready(harness) && harness.innerText.trim() === 'Codex' &&
        ready(button('Start session', main)) && ready(composer) && document.activeElement === composer && !hasMessage(oldReply),
    untilArgs: [station.reply],
  });
  const chooseAlternate = () => click(contents, 'the alternate model', ({visible}) =>
    [...document.querySelectorAll('[role="option"]')].find(option => visible(option) && option.innerText.includes('Alternate smoke model')),
    {until: ({sessionPicker}) => sessionPicker('Model')?.innerText.trim() === 'Alternate smoke model'});
  await click(contents, 'a model picker directly in the New composer', ({composer, sessionPicker}) => {
    const picker = sessionPicker('Model');
    return composer?.closest('.conversation-composer')?.contains(picker) && picker;
  });
  await chooseAlternate();
  await click(contents, 'the message composer after choosing a draft model', ({composer}) => composer, {until: ({composer}) => document.activeElement === composer});
  await typeMessage(contents, 'An unsent draft for a new workspace');
  await selectSession(contents, orchard, station, {
    until: ({composer}) => composer.value === '',
  });
  await clickButton(contents, 'New session', 'nav', {
    until: ({composer}, draft) => document.activeElement === composer && composer.value === draft,
    untilArgs: ['An unsent draft for a new workspace'],
  });
  await expectPage(contents, 'the chosen model restored with the New draft',
    ({sessionPicker}) => sessionPicker('Model')?.innerText.trim() === 'Alternate smoke model');
  await selectSession(contents, orchard, station);
  const beforeModelPick = await protocolFrames();
  await click(contents, 'the model picker for the saved session', ({sessionPicker}) => sessionPicker('Model'));
  await chooseAlternate();
  await click(contents, 'the message composer after choosing a model', ({composer}) => composer, {until: ({composer}) => document.activeElement === composer});
  assert.deepEqual(await protocolFrames(), beforeModelPick, 'Choosing a model for a saved session must not contact a harness');

  await typeMessage(contents, approvalTurn.prompt, {
    until: ({button, main, ready}) => ready(button('Send', main)),
  });
  await clickButton(contents, 'Send', 'main', {
    until: ({button, hasMessage, ready, transcript}, prompt, partial, command, remainder) =>
        hasMessage(prompt) && hasMessage(partial) && !hasMessage(remainder.trim()) &&
        hasMessage(command) && ready(button('Deny', transcript)),
    untilArgs: [approvalTurn.prompt, approvalTurn.partial, approvalTurn.command, approvalTurn.remainder],
  });
  await expectPage(contents, 'a decision wait has no misleading Escape hint', ({composer, main, visible}) =>
    visible(main.querySelector('.conversation-composer .composer-status[data-phase="waiting"]')) &&
    !main.querySelector('.composer-interrupt-hint') && !composer.getAttribute('aria-keyshortcuts'));
  const blockedDraft = 'This draft must not be sent while a decision is pending';
  await typeMessage(contents, blockedDraft);
  await clickButton(contents, 'Steer', 'main', {
    until: ({composer, main}, draft) =>
      composer.value === draft && main.querySelector('.composer-area .action-error')?.innerText.includes('Answer the pending decision'),
    untilArgs: [blockedDraft],
  });
  await clickButton(contents, 'Deny', 'transcript', {
    until: ({button, composer, hasMessage, main, ready, transcript}, partial, remainder, draft) =>
        hasMessage(partial) && hasMessage(remainder.trim()) &&
        !button('Deny', transcript) && !button('Interrupt', main) && ready(composer) && composer.value === draft,
    untilArgs: [approvalTurn.partial, approvalTurn.remainder, blockedDraft],
  });
  await click(contents, 'the retained draft is editable', ({composer}) => composer, {until: ({composer}) => document.activeElement === composer});
  await press(contents, 'A', {in: ({composer}) => composer, modifiers: ['control'],
    until: ({composer}) => composer.selectionStart === 0 && composer.selectionEnd === composer.value.length});
  await press(contents, 'Backspace', {in: ({composer}) => composer,
    until: ({composer}) => composer.value === '',
  });
  const replied = (await protocolFrames()).slice(interrupted.length);
  const orchardResume = replied.find(frame => frame.method === 'thread/resume');
  assert.equal(orchardResume?.params.cwd, join(process.env.OMGUI_SMOKE_ROOT, 'orchard'));
  assert.equal(orchardResume?.params.model, 'offline-alternate');
  const approvalStart = replied.find(frame => frame.method === 'turn/start' && frame.params.input[0].text === approvalTurn.prompt);
  assert.equal(approvalStart?.params.threadId, orchardResume.params.threadId);
  assert.equal(approvalStart?.params.model, 'offline-alternate');
  assert.deepEqual(replied.find(frame => frame.id === approvalId)?.result, {decision: 'decline'});
  assert.ok(!replied.some(frame => frame.method === 'turn/start' && frame.params.input[0].text === blockedDraft),
    'Resolving a pending decision must not dispatch a blocked draft');
  await exerciseTiling(window, BrowserWindow);
  return exerciseUserTiles(window, BrowserWindow, consent, tileUI);
}

export async function run({window, root, electron: {BrowserWindow, dialog}}) {
  const consent = interceptMessageBoxes(dialog);
  try {
    return await restore(window, root, consent, () => exercise(window, BrowserWindow, consent));
  } finally { consent.restore(); }
}
