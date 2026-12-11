import assert from 'node:assert/strict';
import {once} from 'node:events';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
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
  async function clearDraft() {
    await focusMessage();
    pressKey(contents, 'A', ['control']);
    pressKey(contents, 'Backspace');
    await expectPage(contents, 'the test draft has been deliberately cleared', ({composer}) => composer.value === '');
  }
  async function openApproval(approval, draft) {
    await focusMessage();
    await typeMessage(contents, approval.prompt);
    pressKey(contents, 'Enter');
    await expectPage(contents, 'the empty composer for the running turn', ({composer, ready}) =>
      ready(composer) && document.activeElement === composer && composer.value === '');
    await typeMessage(contents, draft);
    await writeFile(join(process.env.OMGUI_SMOKE_ROOT, approval.id), '');
    await expectPage(contents, 'a live command decision without stealing composer focus',
      ({button, composer, ready, transcript}, command, value) => transcript.innerText.includes(command) &&
        ready(button('Deny', transcript)) && composer.value === value && document.activeElement === composer,
      approval.command, draft);
  }
  function typeDigit(key) {
    contents.sendInputEvent({type: 'keyDown', keyCode: key});
    contents.sendInputEvent({type: 'char', keyCode: key});
    contents.sendInputEvent({type: 'keyUp', keyCode: key});
  }

  const [allow, deny, mixed] = keyboardApprovals;
  const answerIds = [...keyboardApprovals.map(approval => approval.id), approvalQuestion.id, approvalForm.id];
  const answerFrames = async () => (await protocolFrames()).filter(frame => answerIds.includes(frame.id))
    .map(({id, result}) => ({id, result}));
  const draft = 'Keep this orchard draft';
  await openApproval(allow, draft);
  typeDigit('3');
  await expectPage(contents, '3 entered into the still-focused draft', ({composer}, expected) =>
    composer.value === expected && document.activeElement === composer, `${draft}3`);
  assert.deepEqual(await answerFrames(), [], 'Composer typing must not answer the approval');

  pressKey(contents, 'Tab', ['shift']);
  await expectPage(contents, 'Shift+Tab reaches the neutral approval keyboard cue', ({transcript}) => {
    const element = document.activeElement;
    return transcript.contains(element) && element.textContent.includes('then Enter') && !element.matches('button, textarea');
  });
  pressKey(contents, 'Enter');
  await expectPage(contents, 'Enter without a choice leaves the approval pending', ({button, ready, transcript}) =>
    ready(button('Deny', transcript)));
  assert.deepEqual(await answerFrames(), [], 'Enter on the hint alone must not answer the approval');
  await screenshot(contents);
  typeDigit('1');
  await expectPage(contents, '1 focuses Allow once without submitting', ({button, transcript}) =>
    document.activeElement === button('Allow once', transcript));
  assert.deepEqual(await answerFrames(), [], 'A number focuses the choice but does not answer the approval');
  pressKey(contents, 'Enter');
  await expectPage(contents, 'Allow once completes the intended turn and preserves the draft',
    ({composer, hasMessage}, value) => hasMessage('The sample folder was approved.') && composer.value === value, `${draft}3`);

  await clearDraft();
  await openApproval(deny, draft);
  await expectPage(contents, 'a simultaneous pending question', ({button, ready, transcript}) =>
    ready(button('Skip question', transcript)));
  pressKey(contents, 'Enter');
  await expectPage(contents, 'Enter in Message cannot submit while input is pending',
    ({composer, main}, value) => composer.value === value && document.activeElement === composer &&
      main.querySelector('.composer-area .action-error')?.innerText.includes('Answer the pending decision'), draft);

  await clickButton(contents, 'Rules', 'main');
  await expectPage(contents, 'the open Rules dialog focus is isolated', () =>
    document.activeElement.closest('dialog[open][aria-label="Configs"]') !== null);
  typeDigit('3');
  await expectPage(contents, 'a digit does not leave the Rules dialog', () =>
    document.activeElement.closest('dialog[open][aria-label="Configs"]') !== null);
  assert.deepEqual(await answerFrames(), [{id: allow.id, result: {decision: 'accept'}}]);
  pressKey(contents, 'Escape');
  await expectPage(contents, 'Rules dismissed without answering the decision', ({button, ready, transcript}) =>
    ready(button('Deny', transcript)) && !document.querySelector('dialog[open][aria-label="Configs"]'));

  const reason = await expectPage(contents, 'a denial reason textarea', ({point, transcript}) =>
    point([...transcript.querySelectorAll('textarea')].find(input => [...input.labels].some(label =>
      label.textContent.includes('Reason for denying')))));
  mouseClick(contents, reason);
  typeDigit('1');
  pressKey(contents, 'Enter');
  await expectPage(contents, '1 and Enter edit the reason, not the approval', ({button, ready, transcript}) =>
    document.activeElement.matches('textarea') && document.activeElement.value === '1\n' && ready(button('Deny', transcript)));
  assert.deepEqual(await answerFrames(), [{id: allow.id, result: {decision: 'accept'}}]);

  pressKey(contents, 'Tab');
  await expectPage(contents, 'Tab from the denial reason reaches the approval buttons', ({button, transcript}) =>
    document.activeElement === button('Allow once', transcript));
  typeDigit('3');
  await expectPage(contents, '3 focuses Deny', ({button, transcript}) =>
    document.activeElement === button('Deny', transcript));
  pressKey(contents, 'Enter');
  await expectPage(contents, 'explicit denial leaves the simultaneous question and draft intact',
    ({button, composer, ready, transcript}, value) =>
      !button('Deny', transcript) && ready(button('Skip question', transcript)) && composer.value === value, draft);
  assert.deepEqual(await answerFrames(), [
    {id: allow.id, result: {decision: 'accept'}},
    {id: deny.id, result: {decision: 'decline'}},
  ]);

  mouseClick(contents, await expectPage(contents, 'the written question answer', ({point, transcript}) =>
    point([...transcript.querySelectorAll('textarea')].find(input => [...input.labels].some(label =>
      label.textContent.includes('write your own answer'))))));
  typeDigit('2');
  await expectPage(contents, '2 is entered into the real question input', () => document.activeElement.value === '2');
  await clickButton(contents, 'Send written answer', 'transcript');
  await expectPage(contents, 'the written answer completes its own decision without submitting the composer draft',
    ({composer, hasMessage}, value) => hasMessage('The sample question was answered.') && composer.value === value, draft);
  const firstAnswers = [
    {id: allow.id, result: {decision: 'accept'}},
    {id: deny.id, result: {decision: 'decline'}},
    {id: approvalQuestion.id, result: {answers: {bed: {answers: ['2']}}}},
  ];
  assert.deepEqual(await answerFrames(), firstAnswers);

  await clearDraft();
  await openApproval(mixed, draft);
  await expectPage(contents, 'a required form after the pending approval', ({button, ready, transcript}) =>
    ready(button('Skip form', transcript)) &&
    (button('Deny', transcript).compareDocumentPosition(button('Skip form', transcript)) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0);
  // Following the transcript keeps the scroll-to-latest button out of the
  // backward Tab path. Do this through the visible control if it appeared.
  const latest = await evaluate(contents, ({button, main, point}) =>
    point(button('New messages', main) ?? button('Scroll to bottom', main)));
  if (latest) mouseClick(contents, latest);
  await expectPage(contents, 'all decision controls are above the composer',
    ({button, main, transcript, composer, visible}) => {
      const skip = button('Skip form', transcript);
      return skip.getBoundingClientRect().bottom < composer.getBoundingClientRect().top &&
        !visible(button('New messages', main)) && !visible(button('Scroll to bottom', main));
    });
  await focusMessage();
  pressKey(contents, 'Tab', ['shift']);
  await evaluate(contents, () => new Promise(resolve =>
    requestAnimationFrame(() => requestAnimationFrame(() => resolve(null)))));
  await screenshot(contents, 'mixed');
  typeDigit('1');
  pressKey(contents, 'Enter');
  const firstMixedAnswer = await waitFor(async () => (await answerFrames())[firstAnswers.length],
    () => 'The approval keyboard sequence did not answer either pending card');
  assert.deepEqual(firstMixedAnswer, {id: mixed.id, result: {decision: 'accept'}},
    'Shift+Tab, 1, Enter must allow once, not skip the simultaneous form');
  await expectPage(contents, 'approval resolved, form still reachable, and draft preserved',
    ({button, composer, ready, transcript}, value) =>
      !button('Deny', transcript) && ready(button('Skip form', transcript)) && composer.value === value, draft);

  // Reach and operate the separate form using only native keyboard navigation.
  await focusMessage();
  pressKey(contents, 'Tab', ['shift']);
  pressKey(contents, 'Tab', ['shift']);
  pressKey(contents, 'Tab', ['shift']);
  await expectPage(contents, 'backward Tab into the remaining form choices', ({transcript}) =>
    transcript.contains(document.activeElement) && document.activeElement.matches('input[type="radio"][value="1"]'));
  pressKey(contents, 'Up');
  await expectPage(contents, 'the first form choice is selected', () =>
    document.activeElement.matches('input[type="radio"][value="0"]:checked'));
  pressKey(contents, 'Tab');
  await expectPage(contents, 'Tab reaches the explicit form submit button', ({button, transcript}) =>
    document.activeElement === button('Submit form', transcript));
  pressKey(contents, 'Enter');
  await expectPage(contents, 'the form answer finishes the turn without clearing the draft', ({composer, hasMessage}, value) =>
    hasMessage('The bed choice was answered.') && composer.value === value, draft);
  assert.deepEqual(await answerFrames(), [...firstAnswers, firstMixedAnswer,
    {id: approvalForm.id, result: {action: 'accept', content: {bed: 'East'}}}]);
  assert.deepEqual((await protocolFrames()).filter(frame => frame.method === 'turn/start')
    .map(frame => frame.params.input[0].text), [allow.prompt, deny.prompt, mixed.prompt]);
}
