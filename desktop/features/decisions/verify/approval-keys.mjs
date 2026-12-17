import assert from 'node:assert/strict';
import {once} from 'node:events';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {isDeepStrictEqual} from 'node:util';
import {approvalForm, approvalQuestion, keyboardApprovals, orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';

export async function exerciseApprovalKeys(window, {
  click, clickButton, evaluate, expectPage, focusWindow, press, protocolFrames, screenshot, selectSession, typeMessage, waitFor,
}) {
  const contents = window.webContents;
  await once(contents, 'did-finish-load');
  window.setContentSize(1280, 800);
  await focusWindow(window);
  await selectSession(contents, orchard, station);

  const message = ({composer}) => composer;
  const focusMessage = () => click(contents, 'the Message field', message, {
    until: ({composer}) => document.activeElement === composer,
  });
  async function focusMessageAtLatest() {
    await settle();
    const latest = await evaluate(contents, ({button, main, point}) =>
      point(button('New messages', main) ?? button('Scroll to bottom', main)));
    if (latest) {
      await click(contents, 'the latest decisions', ({button, main}) =>
        button('New messages', main) ?? button('Scroll to bottom', main), {until: ({button, main}) =>
        !button('New messages', main) && !button('Scroll to bottom', main)});
    }
    await focusMessage();
  }
  async function clearDraft() {
    await focusMessage();
    await press(contents, 'A', {in: message, modifiers: ['control'], until: ({composer}) =>
      composer.selectionStart === 0 && composer.selectionEnd === composer.value.length});
    await press(contents, 'Backspace', {in: message, until: ({composer}) => composer.value === ''});
  }
  async function openApproval(approval, draft, companion = null) {
    await focusMessage();
    await typeMessage(contents, approval.prompt);
    await press(contents, 'Enter', {in: message, until: ({composer, ready}) =>
      ready(composer) && document.activeElement === composer && composer.value === ''});
    expected.submissions.push({method: 'turn/start', input: [approval.prompt]});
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
  const typeDigit = (key, target, until, ...untilArgs) =>
    press(contents, key, {in: target, char: key, until, untilArgs});
  const hint = ({transcript}) => transcript.querySelector('.approval-shortcut-hint');
  const textArea = ({transcript}) => transcript.querySelector('textarea:focus');
  const radio = ({transcript}) => transcript.querySelector('input[type="radio"]:focus');
  const decisionButton = ({button, transcript}, label) => button(label, transcript);
  const confirm = (label, until, ...untilArgs) =>
    press(contents, 'Enter', {in: decisionButton, args: [label], until, untilArgs});
  const draftFocused = ({composer}, expected) => composer.value === expected && document.activeElement === composer;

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
      await press(contents, 'Tab', {in: () => document.activeElement, modifiers: backward ? ['shift'] : []});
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
  await typeDigit('3', message, draftFocused, `${draft}3`);
  await expectUnsubmitted('Typing 3 in Message', `${draft}3`);

  await tabTo({name: 'hint', description: 'the neutral approval keyboard cue', backward: true}, onApprovalHint);
  await press(contents, 'Enter', {in: hint, until: page =>
    document.activeElement === page.transcript.querySelector('.approval-shortcut-hint') &&
      page.ready(page.button('Deny', page.transcript))});
  await expectUnsubmitted('Enter on the cue without a choice', `${draft}3`);
  await screenshot(contents);
  await typeDigit('1', hint, onButton, 'Allow once');
  await expectUnsubmitted('Selecting Allow once with 1', `${draft}3`);
  await screenshot(contents, 'allow');
  await confirm('Allow once', ({composer, hasMessage}, value) =>
    hasMessage('The sample folder was approved.') && composer.value === value, `${draft}3`);
  await expectReply(allow.id, {decision: allow.decision});

  await clearDraft();
  await openApproval(deny, draft, 'Skip question');
  await press(contents, 'Enter', {in: message, until: ({composer, main}, value) =>
    composer.value === value && document.activeElement === composer &&
    main.querySelector('.composer-area .action-error')?.innerText.includes('Answer the pending decision'), untilArgs: [draft]});
  await expectUnsubmitted('Enter in Message while input is pending', draft);

  const rulesFocus = () => document.activeElement.closest('dialog[open][aria-label="Configs"]') && document.activeElement;
  const inRules = () => document.activeElement.closest('dialog[open][aria-label="Configs"]') !== null;
  await clickButton(contents, 'Rules', 'main', {until: inRules});
  await typeDigit('3', rulesFocus, inRules);
  await expectUnsubmitted('Typing 3 in Rules', draft);
  await press(contents, 'Escape', {in: rulesFocus, until: ({button, ready, transcript}) =>
    ready(button('Deny', transcript)) && !document.querySelector('dialog[open][aria-label="Configs"]')});

  await focusMessageAtLatest();
  await tabTo({name: 'question-input', description: 'the written question answer', backward: true}, onTextArea, writtenLabel);
  await typeDigit('2', textArea, onTextArea, writtenLabel, '2');
  await expectUnsubmitted('Typing 2 in the question beside the approval', draft);
  await screenshot(contents, 'question');

  await tabTo({name: 'denial-reason', description: 'the denial reason', backward: true}, onTextArea, reasonLabel);
  await typeDigit('1', textArea, onTextArea, reasonLabel, '1');
  await press(contents, 'Enter', {in: textArea, until: onTextArea, untilArgs: [reasonLabel, '1\n']});
  await expectUnsubmitted('Typing 1 and Enter in the denial reason', draft);

  await tabTo({name: 'approval-choices', description: 'the approval choices'}, approvalChoices);
  await typeDigit('3', ({transcript}) => transcript.querySelector('[data-approval-choices] button:focus'), onButton, 'Deny');
  await expectUnsubmitted('Selecting Deny with 3', draft);
  await screenshot(contents, 'deny');
  await confirm('Deny',
    ({button, composer, ready, transcript}, value, label) => {
      const written = [...transcript.querySelectorAll('textarea')].find(input =>
        [...input.labels].some(node => node.textContent.includes(label)));
      return !button('Deny', transcript) && ready(button('Send written answer', transcript)) &&
        written?.value === '2' && composer.value === value;
    }, draft, writtenLabel);
  await expectReply(deny.id, {decision: deny.decision});

  await focusMessageAtLatest();
  await tabTo({name: 'question-submit', description: 'Send written answer', backward: true}, onButton, 'Send written answer');
  await confirm('Send written answer', ({composer, hasMessage}, value) =>
    hasMessage('The sample question was answered.') && composer.value === value, draft);
  await expectReply(approvalQuestion.id, {answers: {bed: {answers: ['2']}}});

  await clearDraft();
  await openApproval(mixed, draft, 'Skip form');
  await press(contents, 'End', {in: message, modifiers: ['control']});
  await typeDigit('1', message, draftFocused, `${draft}1`);
  await expectUnsubmitted('Typing 1 in Message beside the approval and form', `${draft}1`);
  await press(contents, 'Backspace', {in: message, until: ({composer}, value) => composer.value === value, untilArgs: [draft]});

  await focusMessageAtLatest();
  await tabTo({name: 'mixed-form', description: 'a choice on the pending form', backward: true}, onFormChoice);
  await press(contents, 'Enter', {in: radio, until: onFormChoice, untilArgs: [null, false]});
  await expectUnsubmitted('Enter on an unselected form choice', draft);
  await typeDigit('1', radio, onFormChoice, 'East', true);
  await expectUnsubmitted('Selecting East with 1 while approval is pending', draft);
  await screenshot(contents, 'form');

  await focusMessageAtLatest();
  await tabTo({name: 'mixed-hint', description: 'the approval keyboard cue with a pending form', backward: true}, onApprovalHint);
  await screenshot(contents, 'mixed');
  await press(contents, 'Enter', {in: hint, until: ({button, ready, transcript}) =>
    ready(button('Deny', transcript)) && ready(button('Skip form', transcript))});
  await expectUnsubmitted('Enter on the cue beside the form, without a choice', draft);
  await typeDigit('1', hint, onButton, 'Allow once');
  await expectUnsubmitted('Selecting Allow once with 1 while the form is pending', draft);
  await confirm('Allow once', ({button, composer, ready, transcript}, value) =>
    !button('Deny', transcript) && ready(button('Skip form', transcript)) && composer.value === value, draft);
  await expectReply(mixed.id, {decision: mixed.decision});

  await focusMessageAtLatest();
  await tabTo({name: 'remaining-form', description: 'the remaining form choices', backward: true}, onFormChoice);
  await expectPage(contents, 'the selected East answer survived resolving the approval', onFormChoice, 'East', true);
  await tabTo({name: 'form-submit', description: 'Submit form'}, onButton, 'Submit form');
  await confirm('Submit form', ({composer, hasMessage}, value) =>
    hasMessage('The bed choice was answered.') && composer.value === value, draft);
  await expectReply(approvalForm.id, {action: 'accept', content: {bed: 'East'}});
  await expectUnsubmitted('Finishing the replay', draft);
}
