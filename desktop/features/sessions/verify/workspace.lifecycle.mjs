import assert from 'node:assert/strict';
import {once} from 'node:events';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {renderer} from '../../../../tooling/driver/isolation.mjs';
import {ready, tileUI, clickButton, expectPage, mouseClick, pressKey, screenshot, selectSession, typeMessage, viewport} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {exerciseTiling} from '../../tiling/verify/arrange.mjs';
import {recover, restore} from '../../user-tiles/verify/recovery.mjs';
import {activityTurn, approvalId, approvalTurn, queuedSurvey, interruptTurn, orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {exerciseUserTiles, interceptSessionConsent} from '../../user-tiles/verify/user-tile.mjs';

export const verify = recover;

async function exercise(window, BrowserWindow, consent) {
  const contents = window.webContents;
  await once(contents, 'did-finish-load');
  assert.equal(contents.getURL(), renderer.href);
  window.focus();
  contents.focus();
  window.setContentSize(1280, 800);

  await selectSession(contents, orchard, station);
  await viewport(window, 1280, 800, false);
  await expectPage(contents, 'the saved model named in the composer without an inline ID field', ({button, main, ready, visible}) =>
    ready(button('Model: Offline Smoke', main)) && !visible(document.querySelector('input[name="model"]')) && !button('Set model'));
  await clickButton(contents, 'Model: Offline Smoke', 'main');
  await expectPage(contents, 'the model entry opens with keyboard focus', () => document.activeElement.matches('input[name="model"]'));
  pressKey(contents, 'Escape');
  await expectPage(contents, 'Escape dismisses model entry and returns focus to the model control', ({button, main, visible}) =>
    document.activeElement === button('Model: Offline Smoke', main) && !visible(document.querySelector('input[name="model"]')));
  pressKey(contents, 'Enter');
  await expectPage(contents, 'Enter reopens the focused model control', () => document.activeElement.matches('input[name="model"]'));
  await contents.insertText('offline-alternate');
  pressKey(contents, 'Enter');
  await expectPage(contents, 'a typed model ID updates the compact control and closes the entry', ({button, main, ready, visible}) =>
    ready(button('Model: Offline Alternate', main)) && !visible(document.querySelector('input[name="model"]')));
  await clickButton(contents, 'Model: Offline Alternate', 'main');
  await clickButton(contents, 'Undo change');
  await expectPage(contents, 'cancel restores the saved model', ({button, main, ready}) => ready(button('Model: Offline Smoke', main)));
  async function clickStationAction(action) {
    const row = await expectPage(contents, 'the station session row', ({button, nav, point}, title) => {
      const toggle = button(`Session actions: ${title}`, nav);
      const disclosure = point(toggle);
      if (disclosure) return {disclosure, expanded: toggle.getAttribute('aria-expanded') === 'true'};
      const hover = point(button(title, nav));
      return hover && {hover};
    }, station.prompt);
    if (row.disclosure) {
      if (!row.expanded) mouseClick(contents, row.disclosure);
    } else {
      contents.sendInputEvent({type: 'mouseMove', ...row.hover});
    }
    await clickButton(contents, `${action}: ${station.prompt}`, 'nav');
  }
  await clickStationAction('Pin session');
  await expectPage(contents, 'the station chat in Pinned without changing the active chat',
    ({button, headingIs, nav}, pinned, active) =>
      headingIs(active) && !!button(pinned, nav.querySelector('section[aria-label="Pinned"]')),
    station.prompt, orchard.prompt);
  await clickStationAction('Unpin session');
  await expectPage(contents, 'the station chat back in Recents', ({button, nav}, title) =>
    !!button(title, nav.querySelector('section[aria-label="Recents"]')), station.prompt);
  await clickStationAction('Delete session');
  await expectPage(contents, 'delete confirmation before touching history', ({button, point}) =>
    point(button('Cancel', document.querySelector('dialog[open][aria-label="Delete session"]'))));
  await clickButton(contents, 'Cancel');
  await expectPage(contents, 'the cancelled deletion preserves the station chat', ({button, nav}, title) =>
    !document.querySelector('dialog[open][aria-label="Delete session"]') && !!button(title, nav), station.prompt);
  for (const title of ['Usage', 'Updates', 'Configs', 'Settings']) {
    await clickButton(contents, title === 'Usage' ? 'Details' : title, 'nav');
    await expectPage(contents, `the ${title} workspace panel`, ({button, point}, title) => {
      const panel = document.querySelector(`dialog[open][aria-label="${title}"]`);
      return panel && point(button('Close', panel));
    }, title);
    pressKey(contents, 'Escape');
    await expectPage(contents, `dismissed ${title} panel`, (_page, title) =>
      !document.querySelector(`dialog[open][aria-label="${title}"]`), title);
  }
  await selectSession(contents, station, orchard);
  assert.deepEqual(await protocolFrames(), [], 'Reading stored transcripts must not launch a harness');

  await typeMessage(contents, interruptTurn.prompt);
  await expectPage(contents, 'Send to be enabled before submitting with Enter', ({button, main, ready}) => ready(button('Send', main)));
  pressKey(contents, 'Enter');
  await expectPage(contents, 'a live reply and enabled Interrupt', ({button, hasMessage, main, ready}, prompt, reply) =>
    hasMessage(prompt) && hasMessage(reply) && ready(button('Interrupt', main)), interruptTurn.prompt, interruptTurn.reply);
  await expectPage(contents, 'a focused working composer offering Escape to interrupt', ({composer, main, visible}) =>
    composer === document.activeElement && composer.getAttribute('aria-keyshortcuts')?.split(' ').includes('Escape') &&
    visible(main.querySelector('.conversation-composer .composer-status[data-phase="working"]')));
  pressKey(contents, 'Escape');
  await expectPage(contents, 'the interrupted turn to return to idle', ({button, composer, hasMessage, main, ready, visible}, reply) =>
    hasMessage(reply) && ready(composer) && !button('Interrupt', main) &&
    [...main.querySelectorAll('[role="status"]')].some(status => visible(status) && status.textContent.trim() === 'Interrupted'),
    interruptTurn.reply);
  const interrupted = await protocolFrames();
  const stationResume = interrupted.find(frame => frame.method === 'thread/resume');
  assert.equal(stationResume?.params.cwd, join(process.env.OMGUI_SMOKE_ROOT, 'station'));
  assert.equal(interrupted.find(frame => frame.method === 'turn/start')?.params.input[0].text, interruptTurn.prompt);
  assert.equal(interrupted.find(frame => frame.method === 'turn/interrupt')?.params.threadId, stationResume.params.threadId);

  await typeMessage(contents, queuedSurvey.prompt);
  await clickButton(contents, 'Send', 'main');
  await expectPage(contents, 'the station chat running indicator', ({button, hasMessage, nav}, title, reply) =>
    hasMessage(reply) && !!button(title, nav)?.closest('.session-entry')?.querySelector('[aria-label="Running"]'), station.prompt, queuedSurvey.reply);
  await typeMessage(contents, station.prompt);
  await screenshot(contents, 'busy-queue');
  pressKey(contents, 'Enter');
  await expectPage(contents, 'queued bubble without a duplicate composer notice', ({button, composer, main, ready, transcript}, prompt) =>
    composer.value === '' && ready(button('Interrupt', main)) && transcript.querySelector('.queued-bubble')?.innerText.includes(prompt) &&
    !main.querySelector('.conversation-composer')?.innerText.includes('Message queued for delivery.'), station.prompt);
  await clickButton(contents, 'Settings', 'nav');
  mouseClick(contents, await expectPage(contents, 'Steer setting', ({point}) =>
    point([...document.querySelectorAll('dialog[open] button')].find(b => b.textContent.trim() === 'Steer'))));
  await expectPage(contents, 'composer follows saved Steer setting', ({composer}) => composer?.placeholder === 'Steer a message…');
  await screenshot(contents, 'busy-settings');
  pressKey(contents, 'Escape');
  mouseClick(contents, await expectPage(contents, 'composer after settings', ({composer, point}) => point(composer)));
  await typeMessage(contents, activityTurn.prompt);
  await expectPage(contents, 'Steer is the default action for this draft', ({button, main, ready}) => ready(button('Steer', main)));
  pressKey(contents, 'Enter', ['control']);
  await expectPage(contents, 'Ctrl+Enter queues after earlier follow-ups when Steer is the default',
    ({composer, transcript}, followup, later) => {
      const rows = [...transcript.querySelectorAll('.queued-bubble')];
      return !composer.value && rows.length === 2 && rows[0].innerText.includes(followup) && rows[1].innerText.includes(later);
    }, station.prompt, activityTurn.prompt);
  await screenshot(contents, 'running');
  await selectSession(contents, orchard, station);
  await writeFile(join(process.env.OMGUI_SMOKE_ROOT, queuedSurvey.release), '');
  await expectPage(contents, 'a completed background session marked done', ({button, nav}, title) =>
    !!button(title, nav)?.closest('.session-entry')?.querySelector('[aria-label="Done"]'), station.prompt);
  await screenshot(contents, 'done');
  await selectSession(contents, station, orchard, {expected: queuedSurvey.finished});
  await expectPage(contents, 'the queued prompt receives a reply', ({hasMessage}, reply) => hasMessage(reply), activityTurn.reply);
  const queuedTurns = (await protocolFrames()).filter(frame => frame.method === 'turn/start').map(frame => frame.params.input[0].text);
  assert.deepEqual(queuedTurns.slice(-3), [queuedSurvey.prompt, station.prompt, activityTurn.prompt]);
  await expectPage(contents, 'opening the station chat clears its done indicator', ({button, nav}, title) =>
    !button(title, nav)?.closest('.session-entry')?.querySelector('[aria-label="Done"]'), station.prompt);

  await expectPage(contents, 'a live model picker populated by Codex',
    ({ready, sessionPicker}) => ready(sessionPicker('Model')));

  await clickButton(contents, 'New session', 'nav');
  await expectPage(contents, 'the new workspace with Codex available, an enabled Start session, and no old transcript',
    ({button, composer, harness, hasMessage, headingIs, main, ready}, oldReply) =>
      headingIs('New session') && ready(harness) && harness.innerText.trim() === 'Codex' &&
      ready(button('Start session', main)) && ready(composer) && document.activeElement === composer && !hasMessage(oldReply),
    station.reply);
  mouseClick(contents, await expectPage(contents, 'a model picker directly in the New composer',
    ({composer, point, sessionPicker}) => {
      const picker = sessionPicker('Model');
      return composer?.closest('.conversation-composer')?.contains(picker) ? point(picker) : null;
    }));
  mouseClick(contents, await expectPage(contents, 'the alternate draft model', ({point, visible}) =>
    point([...document.querySelectorAll('[role="option"]')].find(option =>
      visible(option) && option.innerText.includes('Alternate smoke model')))));
  mouseClick(contents, await expectPage(contents, 'the message composer after choosing a draft model',
    ({composer, point}) => point(composer)));
  await typeMessage(contents, 'An unsent draft for a new workspace');
  await selectSession(contents, orchard, station);
  await expectPage(contents, 'a clean saved-session composer after leaving the New draft', ({composer}) => composer.value === '');
  await clickButton(contents, 'New session', 'nav');
  await expectPage(contents, 'the independent New draft to be restored',
    ({composer}, draft) => document.activeElement === composer && composer.value === draft,
    'An unsent draft for a new workspace');
  await expectPage(contents, 'the chosen model restored with the New draft',
    ({sessionPicker}) => sessionPicker('Model')?.innerText.trim() === 'Alternate smoke model');
  await selectSession(contents, orchard, station);
  const beforeModelPick = await protocolFrames();
  mouseClick(contents, await expectPage(contents, 'the model picker for the saved session',
    ({point, sessionPicker}) => point(sessionPicker('Model'))));
  mouseClick(contents, await expectPage(contents, 'the alternate Codex model', ({point, visible}) =>
    point([...document.querySelectorAll('[role="option"]')].find(option =>
      visible(option) && option.innerText.includes('Alternate smoke model')))));
  await expectPage(contents, 'the orchard picker displays the pending model', ({sessionPicker}) =>
    sessionPicker('Model')?.innerText.trim() === 'Alternate smoke model');
  mouseClick(contents, await expectPage(contents, 'the message composer after choosing a model', ({composer, point}) => point(composer)));
  assert.deepEqual(await protocolFrames(), beforeModelPick, 'Choosing a model for a saved session must not contact a harness');

  await typeMessage(contents, approvalTurn.prompt);
  await expectPage(contents, 'Send to be enabled', ({button, main, ready}) => ready(button('Send', main)));
  await clickButton(contents, 'Send', 'main');
  await expectPage(contents, 'a streamed reply and actual command approval, before the turn is complete',
    ({button, hasMessage, ready, transcript}, prompt, partial, command, remainder) =>
      hasMessage(prompt) && hasMessage(partial) && !hasMessage(remainder.trim()) &&
      hasMessage(command) && ready(button('Deny', transcript)),
    approvalTurn.prompt, approvalTurn.partial, approvalTurn.command, approvalTurn.remainder);
  await expectPage(contents, 'a decision wait has no misleading Escape hint', ({composer, main, visible}) =>
    visible(main.querySelector('.conversation-composer .composer-status[data-phase="waiting"]')) &&
    !main.querySelector('.composer-interrupt-hint') && !composer.getAttribute('aria-keyshortcuts'));
  const blockedDraft = 'This draft must not be sent while a decision is pending';
  await typeMessage(contents, blockedDraft);
  await clickButton(contents, 'Steer', 'main');
  await expectPage(contents, 'a blocked submit is acknowledged without clearing the draft', ({composer, main}, draft) =>
    composer.value === draft && main.querySelector('.composer-area .action-error')?.innerText.includes('Answer the pending decision'),
    blockedDraft);
  await clickButton(contents, 'Deny', 'transcript');
  await expectPage(contents, 'the completed reply, resolved approval, and unsent draft',
    ({button, composer, hasMessage, main, ready, transcript}, partial, remainder, draft) =>
      hasMessage(partial) && hasMessage(remainder.trim()) &&
      !button('Deny', transcript) && !button('Interrupt', main) && ready(composer) && composer.value === draft,
    approvalTurn.partial, approvalTurn.remainder, blockedDraft);
  mouseClick(contents, await expectPage(contents, 'the retained draft is editable', ({composer, point}) => point(composer)));
  pressKey(contents, 'A', ['control']);
  pressKey(contents, 'Backspace');
  await expectPage(contents, 'the deliberately cleared draft', ({composer}) => composer.value === '');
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
  const consent = interceptSessionConsent(dialog);
  return restore(window, root, consent, async () => {
    return exercise(window, BrowserWindow, consent);
  });
}
