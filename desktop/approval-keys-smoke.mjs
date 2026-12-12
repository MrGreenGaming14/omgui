import assert from 'node:assert/strict';
import {once} from 'node:events';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {isDeepStrictEqual} from 'node:util';
import {approvalForm, approvalQuestion, keyboardApprovals, orchard, station} from './smoke-codex.mjs';

export async function exerciseApprovalKeys(window, {
  clickButton, evaluate, expectPage, mouseClick, pressKey, protocolFrames, screenshot, selectSession, typeMessage, waitFor,
}) {
  const contents = window.webContents;
  await once(contents, 'did-finish-load');
  window.setContentSize(1280, 800);
  window.focus();
  contents.focus();
  await selectSession(contents, orchard, station);

  const focusMessage = async () => mouseClick(contents, await expectPage(contents, 'the Message field',
    ({composer, point}) => point(composer)));
  async function focusMessageAtLatest() {
    // Use the real transcript control if earlier actions left history scrolled up.
    // The keyboard replay starts at the latest decisions, not at the jump button.
    await settle();
    const latest = await evaluate(contents, ({button, main, point}) =>
      point(button('New messages', main) ?? button('Scroll to bottom', main)));
    if (latest) {
      mouseClick(contents, latest);
      await expectPage(contents, 'the transcript at its latest decisions', ({button, main}) =>
        !button('New messages', main) && !button('Scroll to bottom', main));
    }
    await focusMessage();
  }
  async function clearDraft() {
    await focusMessage();
    pressKey(contents, 'A', ['control']);
    pressKey(contents, 'Backspace');
    await expectPage(contents, 'the test draft has been deliberately cleared', ({composer}) => composer.value === '');
  }
  async function openApproval(approval, draft, companion = null) {
    await focusMessage();
    await typeMessage(contents, approval.prompt);
    pressKey(contents, 'Enter');
    expected.submissions.push({method: 'turn/start', input: [approval.prompt]});
    await expectPage(contents, 'the empty composer for the running turn', ({composer, ready}) =>
      ready(composer) && document.activeElement === composer && composer.value === '');
    await typeMessage(contents, draft);
    await writeFile(join(process.env.OMGUI_SMOKE_ROOT, approval.id), '');
    await expectPage(contents, `a live ${approval.command} approval${companion ? ` alongside ${companion}` : ''} without stealing composer focus`,
      ({button, composer, ready, transcript}, command, value, companion) => {
        const deny = button('Deny', transcript);
        return ready(deny) && deny.closest('section[aria-labelledby]')?.innerText.includes(command) &&
          (!companion || ready(button(companion, transcript))) && composer.value === value && document.activeElement === composer;
      }, approval.command, draft, companion);
    await expectUnsubmitted('Receiving the pending decisions', draft);
  }
  function typeDigit(key) {
    contents.sendInputEvent({type: 'keyDown', keyCode: key});
    contents.sendInputEvent({type: 'char', keyCode: key});
    contents.sendInputEvent({type: 'keyUp', keyCode: key});
  }

  const [allow, deny, mixed] = keyboardApprovals;
  const expected = {answers: [], submissions: []};
  async function traffic() {
    const answers = [], submissions = [];
    for (const {id, method, params, result} of await protocolFrames()) {
      if (!method && id !== undefined) answers.push({id, result});
      if (method === 'turn/start' || method === 'turn/steer') {
        submissions.push({method, input: params.input.map(item => item.text)});
      }
    }
    return {answers, submissions};
  }
  const composerDraft = () => evaluate(contents, ({composer}) => composer?.value ?? null);
  const settle = () => evaluate(contents, () => new Promise(resolve =>
    requestAnimationFrame(() => requestAnimationFrame(() => resolve(null)))));
  async function expectUnsubmitted(action, value) {
    await settle();
    assert.deepEqual(await traffic(), expected, `${action} must not answer a decision or send a message`);
    assert.equal(await composerDraft(), value, `Composer draft after ${action}`);
  }
  async function expectReply(id, result) {
    expected.answers.push({id, result});
    const observed = await waitFor(async () => {
      const observed = await traffic();
      return observed.answers.length >= expected.answers.length && observed;
    }, async () => `Confirmation did not answer ${id}; observed protocol: ${JSON.stringify(await traffic())}`);
    assert.deepEqual(observed, expected, `Confirmation must answer only ${id} with the intended result`);
  }
  // Observation only: a page-side WeakMap gives each focused node a stable
  // identity across evaluations without touching the DOM or moving focus.
  const focusedStop = () => evaluate(contents, ({transcript}, key) => {
    const state = globalThis[Symbol.for(key)] ??= {ids: new WeakMap(), next: 0};
    const element = document.activeElement;
    if (!element || element === document.body || element === document.documentElement) {
      return {lost: true, path: element?.localName ?? 'no active element'};
    }
    if (!state.ids.has(element)) state.ids.set(element, ++state.next);
    const id = state.ids.get(element);
    const labelledBy = node => node?.getAttribute('aria-labelledby')?.split(/\s+/)
      .map(id => document.getElementById(id)?.textContent).join(' ').trim();
    const text = element.getAttribute('aria-label') || labelledBy(element) ||
      Array.from(element.labels ?? [], label => label.textContent).join(' ') || element.innerText || '';
    const label = text.trim().replace(/\s+/g, ' ').slice(0, 70);
    const kind = element.localName + (element.matches('input') ? `[type=${element.type}]` : '');
    const card = transcript?.contains(element) ? labelledBy(element.closest('section[aria-labelledby]')) : null;
    return {id, lost: !document.hasFocus(), path: `${kind}${label ? ` ${JSON.stringify(label)}` : ''}${card ? ` in ${card}` : ''}`};
  }, 'omgui.smoke.approvalKeys.focusIdentity');
  // Normal Tab/Shift+Tab traversal, bounded by the page's candidate tab stops.
  // It fails on focus loss, on revisiting a node, or on exhausting the bound,
  // and proves that merely moving focus answered nothing and sent nothing.
  async function tabTo({name, description, backward = false}, target, ...args) {
    await settle();
    const before = await composerDraft();
    const start = await focusedStop();
    const key = backward ? 'Shift+Tab' : 'Tab';
    const limit = await evaluate(contents, ({visible}) => [...document.querySelectorAll(
      'button, a[href], input, select, textarea, summary, [tabindex], [contenteditable]')]
      .filter(element => element.tabIndex >= 0 && !element.matches(':disabled') && visible(element)).length);
    const seen = new Map([[start.id, 0]]);
    const path = [start.path];
    const fail = async (reason, observed, draft) => {
      let capture = '';
      try {
        await screenshot(contents, `traversal-${name}`);
      } catch (error) {
        capture = `\nFailure screenshot unavailable: ${error.message}`;
      }
      assert.fail(`${key} to ${description}: ${reason}\nFocus path: ${path.join(' → ')}\n` +
        `Composer draft: ${JSON.stringify(draft === undefined ? await composerDraft() : draft)} (before: ${JSON.stringify(before)})\n` +
        `Protocol: ${JSON.stringify(observed ?? await traffic())}\nExpected: ${JSON.stringify(expected)}${capture}`);
    };
    if (start.lost) await fail('keyboard focus was already outside the document');
    for (let step = 1; step <= limit; step++) {
      pressKey(contents, 'Tab', backward ? ['shift'] : []);
      await settle();
      const stop = await focusedStop();
      path.push(stop.path);
      if (stop.lost) await fail(`keyboard focus left the document after ${step} presses`);
      if (seen.has(stop.id)) await fail(`focus revisited stop ${seen.get(stop.id)} after ${step} presses`);
      seen.set(stop.id, step);
      if (!await evaluate(contents, target, ...args)) continue;
      const observed = await traffic();
      const draft = await composerDraft();
      if (!isDeepStrictEqual(observed, expected) || draft !== before) {
        await fail('navigation changed the draft or sent a reply/message', observed, draft);
      }
      console.log(`Approval keyboard ${name}: ${key} × ${step}: ${path.join(' → ')}`);
      return;
    }
    await fail(`target not reached across ${limit} candidate stops`);
  }
  const onApprovalHint = ({transcript}) =>
    document.activeElement === transcript.querySelector('.approval-shortcut-hint');
  const onButton = ({button, ready, transcript}, label) => {
    const target = button(label, transcript);
    return ready(target) && document.activeElement === target;
  };
  const onTextArea = ({transcript}, label, value = null) => {
    const input = document.activeElement;
    return transcript.contains(input) && input.matches('textarea') &&
      [...input.labels].some(node => node.textContent.includes(label)) && (value === null || input.value === value);
  };
  const onFormChoice = ({button, ready, transcript}, label = null, checked = null) => {
    const radio = document.activeElement;
    if (!transcript.contains(radio) || !radio.matches('input[type="radio"]') ||
        !ready(button('Skip form', radio.closest('section[aria-labelledby]')))) return false;
    const title = document.getElementById(radio.getAttribute('aria-labelledby'));
    return (checked === null || radio.checked === checked) && (label === null || title?.textContent.trim() === label);
  };
  const approvalChoices = ({transcript}) =>
    transcript.contains(document.activeElement) && document.activeElement.matches('[data-approval-choices] button');
  const reasonLabel = 'Reason for denying';
  const writtenLabel = 'write your own answer';
  const draft = 'Keep this orchard draft';
  await openApproval(allow, draft);
  typeDigit('3');
  await expectPage(contents, '3 entered into the still-focused draft', ({composer}, expected) =>
    composer.value === expected && document.activeElement === composer, `${draft}3`);
  await expectUnsubmitted('Typing 3 in Message', `${draft}3`);

  await tabTo({name: 'hint', description: 'the neutral approval keyboard cue', backward: true}, onApprovalHint);
  pressKey(contents, 'Enter');
  await expectUnsubmitted('Enter on the cue without a choice', `${draft}3`);
  await expectPage(contents, 'the neutral cue still focused with an approval pending', page =>
    document.activeElement === page.transcript.querySelector('.approval-shortcut-hint') &&
      page.ready(page.button('Deny', page.transcript)));
  await screenshot(contents);
  typeDigit('1');
  await expectPage(contents, '1 focuses Allow once without submitting', onButton, 'Allow once');
  await expectUnsubmitted('Selecting Allow once with 1', `${draft}3`);
  await screenshot(contents, 'allow');
  pressKey(contents, 'Enter');
  await expectReply(allow.id, {decision: allow.decision});
  await expectPage(contents, 'Allow once completes the intended turn and preserves the draft',
    ({composer, hasMessage}, value) => hasMessage('The sample folder was approved.') && composer.value === value, `${draft}3`);

  await clearDraft();
  await openApproval(deny, draft, 'Skip question');
  pressKey(contents, 'Enter');
  await expectPage(contents, 'Enter in Message cannot submit while input is pending',
    ({composer, main}, value) => composer.value === value && document.activeElement === composer &&
      main.querySelector('.composer-area .action-error')?.innerText.includes('Answer the pending decision'), draft);
  await expectUnsubmitted('Enter in Message while input is pending', draft);

  await clickButton(contents, 'Rules', 'main');
  await expectPage(contents, 'the open Rules dialog focus is isolated', () =>
    document.activeElement.closest('dialog[open][aria-label="Configs"]') !== null);
  typeDigit('3');
  await expectPage(contents, 'a digit does not leave the Rules dialog', () =>
    document.activeElement.closest('dialog[open][aria-label="Configs"]') !== null);
  await expectUnsubmitted('Typing 3 in Rules', draft);
  pressKey(contents, 'Escape');
  await expectPage(contents, 'Rules dismissed without answering the decision', ({button, ready, transcript}) =>
    ready(button('Deny', transcript)) && !document.querySelector('dialog[open][aria-label="Configs"]'));

  // Edit both cards before either is answered. Neither text field is a shortcut scope.
  await focusMessageAtLatest();
  await tabTo({name: 'question-input', description: 'the written question answer', backward: true}, onTextArea, writtenLabel);
  typeDigit('2');
  await expectPage(contents, '2 entered in the written question answer', onTextArea, writtenLabel, '2');
  await expectUnsubmitted('Typing 2 in the question beside the approval', draft);
  await screenshot(contents, 'question');

  await tabTo({name: 'denial-reason', description: 'the denial reason', backward: true}, onTextArea, reasonLabel);
  typeDigit('1');
  pressKey(contents, 'Enter');
  await expectPage(contents, '1 and Enter edit the reason instead of answering', onTextArea, reasonLabel, '1\n');
  await expectUnsubmitted('Typing 1 and Enter in the denial reason', draft);

  await tabTo({name: 'approval-choices', description: 'the approval choices'}, approvalChoices);
  typeDigit('3');
  await expectPage(contents, '3 focuses Deny', onButton, 'Deny');
  await expectUnsubmitted('Selecting Deny with 3', draft);
  await screenshot(contents, 'deny');
  pressKey(contents, 'Enter');
  await expectReply(deny.id, {decision: deny.decision});
  await expectPage(contents, 'explicit denial leaves the question and both drafts intact',
    ({button, composer, ready, transcript}, value, label) => {
      const written = [...transcript.querySelectorAll('textarea')].find(input =>
        [...input.labels].some(node => node.textContent.includes(label)));
      return !button('Deny', transcript) && ready(button('Send written answer', transcript)) &&
        written?.value === '2' && composer.value === value;
    }, draft, writtenLabel);

  await focusMessageAtLatest();
  await tabTo({name: 'question-submit', description: 'Send written answer', backward: true}, onButton, 'Send written answer');
  pressKey(contents, 'Enter');
  await expectReply(approvalQuestion.id, {answers: {bed: {answers: ['2']}}});
  await expectPage(contents, 'the written answer completes its own decision without submitting the composer draft',
    ({composer, hasMessage}, value) => hasMessage('The sample question was answered.') && composer.value === value, draft);

  await clearDraft();
  await openApproval(mixed, draft, 'Skip form');
  pressKey(contents, 'End', ['control']);
  typeDigit('1');
  await expectPage(contents, '1 stays text in Message beside the pending approval and form', ({composer}, expected) =>
    composer.value === expected && document.activeElement === composer, `${draft}1`);
  await expectUnsubmitted('Typing 1 in Message beside the approval and form', `${draft}1`);
  pressKey(contents, 'Backspace');
  await expectPage(contents, 'the draft restored in Message', ({composer}, value) => composer.value === value, draft);

  // The same digit selects a form value here and an approval action at the cue.
  await focusMessageAtLatest();
  await tabTo({name: 'mixed-form', description: 'a choice on the pending form', backward: true}, onFormChoice);
  pressKey(contents, 'Enter');
  await expectPage(contents, 'Enter leaves the focused form choice unselected', onFormChoice, null, false);
  await expectUnsubmitted('Enter on an unselected form choice', draft);
  typeDigit('1');
  await expectPage(contents, '1 selects East in the form, not Allow once on the approval', onFormChoice, 'East', true);
  await expectUnsubmitted('Selecting East with 1 while approval is pending', draft);
  await screenshot(contents, 'form');

  await focusMessageAtLatest();
  await tabTo({name: 'mixed-hint', description: 'the approval keyboard cue with a pending form', backward: true}, onApprovalHint);
  await screenshot(contents, 'mixed');
  pressKey(contents, 'Enter');
  await expectUnsubmitted('Enter on the cue beside the form, without a choice', draft);
  await expectPage(contents, 'both cards still pending after Enter on the cue', ({button, ready, transcript}) =>
    ready(button('Deny', transcript)) && ready(button('Skip form', transcript)));
  typeDigit('1');
  await expectPage(contents, '1 focuses Allow once on the approval, not on the form', onButton, 'Allow once');
  await expectUnsubmitted('Selecting Allow once with 1 while the form is pending', draft);
  pressKey(contents, 'Enter');
  await expectReply(mixed.id, {decision: mixed.decision});
  await expectPage(contents, 'approval resolved with the form still pending and the draft preserved',
    ({button, composer, ready, transcript}, value) =>
      !button('Deny', transcript) && ready(button('Skip form', transcript)) && composer.value === value, draft);

  await focusMessageAtLatest();
  await tabTo({name: 'remaining-form', description: 'the remaining form choices', backward: true}, onFormChoice);
  await expectPage(contents, 'the selected East answer survived resolving the approval', onFormChoice, 'East', true);
  await tabTo({name: 'form-submit', description: 'Submit form'}, onButton, 'Submit form');
  pressKey(contents, 'Enter');
  await expectReply(approvalForm.id, {action: 'accept', content: {bed: 'East'}});
  await expectPage(contents, 'the form answer finishes the turn without clearing the draft', ({composer, hasMessage}, value) =>
    hasMessage('The bed choice was answered.') && composer.value === value, draft);
  await expectUnsubmitted('Finishing the replay', draft);
}
