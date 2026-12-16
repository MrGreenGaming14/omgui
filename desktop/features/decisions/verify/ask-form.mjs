import assert from 'node:assert/strict';
import {appendFile, readFile} from 'node:fs/promises';
import {join} from 'node:path';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';
import {catalog, model} from '../../../../tooling/driver/fixtures/omp.mjs';

const colorPrompt = 'Use the ask tool to ask which color I prefer, with exactly Red and Blue as options. After I answer, reply only with the chosen color.';
const optionalPrompt = 'Ask for an optional color preference.';
const log = () => join(process.env.OMGUI_SMOKE_ROOT, 'ask-form-replies.jsonl');
const colorForm = `<form><h2>Color preference</h2>
  <label>Choose a color<select name="color" required>
    <option value="" selected>Choose…</option><option>Red</option><option>Blue</option>
  </select></label><label>Notes<textarea name="notes"></textarea></label></form>`;
const optionalForm = `<form><h2>Optional color</h2>
  <label><input type="radio" name="color" value="Red"/>Red</label>
  <label><input type="radio" name="color" value="Blue"/>Blue</label></form>`;

async function serve() {
  if (!process.argv.includes('rpc-ui') || process.argv.includes('--no-session')) return catalog();
  const emit = frame => console.log(JSON.stringify(frame));
  emit({type: 'ready', protocolVersion: 1, supportedProtocolVersions: [1, 2], maxFrameBytes: 1048576});
  let promptId;
  for await (const line of createInterface({input: process.stdin, crlfDelay: Infinity})) {
    const frame = JSON.parse(line);
    const {type, id, message} = frame;
    const answer = data => emit({type: 'response', id, command: type, success: true, data});
    if (type === 'negotiate_protocol') answer({protocolVersion: 2});
    else if (type === 'get_state') answer({sessionId: 'color-preference', model, isStreaming: false});
    else if (type === 'get_available_models') answer({models: [model]});
    else if (type === 'prompt' && message !== '/rename') {
      assert.ok(message === colorPrompt || message === optionalPrompt, message);
      promptId = id;
      answer({agentInvoked: true});
      emit({type: 'agent_start'});
      emit({type: 'message_start', message: {role: 'user', content: message}});
      const required = message === colorPrompt;
      emit({type: 'extension_ui_request', method: 'form', id: required ? 'required-color' : 'optional-color',
        html: required ? colorForm : optionalForm});
    } else if (type === 'extension_ui_response') {
      await appendFile(log(), `${JSON.stringify(frame)}\n`);
      const text = frame.data?.color || 'No color chosen.';
      emit({type: 'message_end', message: {role: 'assistant', content: [{type: 'text', text}]}});
      emit({type: 'prompt_result', id: promptId, status: 'completed', agentInvoked: true});
    } else answer(type === 'prompt' ? {agentInvoked: false} : {});
  }
}

export async function exerciseAskForm(window, {clickButton, evaluate, expectPage, mouseClick, pressKey, screenshot, typeMessage, waitFor}) {
  const contents = window.webContents;
  async function replies() {
    const text = await readFile(log(), 'utf8').catch(error => {
      if (error.code !== 'ENOENT') throw error;
      return '';
    });
    return text.trim().split('\n').filter(Boolean).map(line => JSON.parse(line));
  }
  async function ask(prompt) {
    await typeMessage(contents, prompt);
    await expectPage(contents, 'the session controls loaded', ({main}) =>
      main.querySelector('[aria-label="Session controls"]')?.getAttribute('aria-busy') === 'false');
    pressKey(contents, 'Enter');
    await expectPage(contents, 'the native form', ({button, main, ready}) => ready(button('Submit form', main)));
  }
  async function expectNoReply() {
    assert.deepEqual(await replies(), []);
    assert.ok(await evaluate(contents, ({button, main, ready}) => ready(button('Submit form', main))),
      'The unanswered form must still be available');
  }
  await expectPage(contents, 'the OMP harness', ({harness, ready}) => ready(harness) && /omp/i.test(harness.innerText));
  await ask(colorPrompt);
  const blank = await expectPage(contents, 'clickable blank space in the transcript', ({transcript}) => {
    const layout = transcript.closest('.chat-layout');
    const {left, right, top, bottom} = layout.getBoundingClientRect();
    for (let y = Math.floor(bottom) - 8; y > top + 8; y -= 12) {
      for (const x of [Math.ceil(left) + 8, Math.floor(right) - 8]) {
        const hit = document.elementFromPoint(x, y);
        if (layout.contains(hit) && hit.contains(transcript)) return {x, y};
      }
    }
    return null;
  });
  mouseClick(contents, blank);
  await expectPage(contents, 'the blank-space click moves focus away from Message',
    ({composer}) => document.activeElement !== composer);
  pressKey(contents, '2');
  pressKey(contents, 'Enter');
  await expectNoReply();

  await clickButton(contents, 'Submit form', 'main');
  await waitFor(async () => await evaluate(contents, ({main}) =>
    [...main.querySelectorAll('[role="alert"]')].some(alert => alert.textContent.includes('“Choose a color” is required.'))) ||
    Boolean((await replies()).length), () => 'The form neither validated nor replied');
  await expectNoReply();
  await screenshot(contents, 'required-open');

  async function focusNotes() {
    mouseClick(contents, await expectPage(contents, 'an editable Notes field', ({main, point}) =>
      point([...main.querySelectorAll('textarea')].find(node => [...node.labels].some(label => label.textContent.trim() === 'Notes')))));
    await expectPage(contents, 'keyboard focus in Notes', () =>
      [...document.activeElement.labels ?? []].some(label => label.textContent.trim() === 'Notes'));
  }
  await focusNotes();
  contents.sendInputEvent({type: 'keyDown', keyCode: '2'});
  contents.sendInputEvent({type: 'char', keyCode: '2'});
  contents.sendInputEvent({type: 'keyUp', keyCode: '2'});
  pressKey(contents, 'Enter');
  await expectPage(contents, '2 and Enter edited the text instead of answering the form', ({main}) =>
    document.activeElement.value === '2\n' && !main.querySelector('input[type="radio"]:checked'));
  await expectNoReply();

  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await clickButton(contents, 'Reset layout', 'menu');
  await expectPage(contents, 'the unrelated confirmation with Cancel focused', ({button, resetDialog, visible}) =>
    visible(resetDialog) && document.activeElement === button('Cancel', resetDialog));
  pressKey(contents, '2');
  pressKey(contents, 'Enter');
  await expectPage(contents, 'the unrelated dialog closed, restored Arrange focus, and left colors unselected',
    ({button, main, menu, paneFor, resetDialog, visible}) => !visible(resetDialog) && !menu &&
      document.activeElement === button('Arrange layout', paneFor('chat')) && !main.querySelector('input[type="radio"]:checked'));
  await expectNoReply();

  await focusNotes();
  pressKey(contents, 'Tab', ['shift']);
  await expectPage(contents, 'the required radio group reached by keyboard', ({main}) => {
    const active = document.activeElement;
    return main.contains(active) && active.matches('input[type="radio"]') &&
      active.closest('[role="radiogroup"]').getAttribute('aria-required') === 'true';
  });
  pressKey(contents, 'Enter');
  await expectNoReply();
  const expectChoice = label => expectPage(contents, `the ${label} choice selected and focused`, (_, expected) => {
    const radio = document.activeElement;
    return radio.matches('input[type="radio"]:checked') &&
      document.getElementById(radio.getAttribute('aria-labelledby'))?.textContent === expected;
  }, label);
  pressKey(contents, '1');
  await expectChoice('Red');
  pressKey(contents, '2');
  await expectChoice('Blue');
  await expectNoReply();
  if (process.env.OMGUI_SCREENSHOT) {
    await evaluate(contents, () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  }
  await screenshot(contents, 'blue-selected');
  pressKey(contents, 'Enter');
  await expectPage(contents, 'the answered form dismissed', ({button, main}) => !button('Submit form', main));
  assert.deepEqual(await replies(), [{type: 'extension_ui_response', id: 'required-color', data: {color: 'Blue', notes: '2\n'}}]);

  mouseClick(contents, await expectPage(contents, 'the composer is ready for the next question', ({button, composer, main, point}) =>
    button('Send', main) && point(composer)));
  await ask(optionalPrompt);
  await expectPage(contents, 'an optional group with a No selection choice and no required announcement', ({main}) => {
    const group = main.querySelector('[role="radiogroup"]');
    const selected = group?.querySelector('input:checked');
    return group?.getAttribute('aria-required') !== 'true' &&
      document.getElementById(selected?.getAttribute('aria-labelledby'))?.textContent === 'No selection';
  });
  await clickButton(contents, 'Submit form', 'main');
  await expectPage(contents, 'the optionally empty form dismissed', ({button, main}) => !button('Submit form', main));
  assert.deepEqual((await replies()).slice(1), [{type: 'extension_ui_response', id: 'optional-color', data: {}}]);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await serve();
