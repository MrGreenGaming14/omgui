import assert from 'node:assert/strict';
import {once} from 'node:events';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {require, script, childRun} from '../../../../tooling/driver/isolation.mjs';
import {waitFor, ready, clickButton, expectPage, mouseClick, pressKey, screenshot, selectSession, typeMessage} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {backgroundQuestion, backgroundTurn, keyboardApprovals, orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';

export const ownsQuit = true;
const backgroundSessionTitle = 'general';
const notices = [];

export async function seedOrchard({native, data, orchardId}) {
  await native.renameSession(data, orchardId, backgroundSessionTitle);
}

export function before({Notification, app}) {
  assert.ok(Object.hasOwn(Notification.prototype, 'show'), 'Electron Notification.show must be patchable on its prototype');
  Notification.isSupported = () => true;
  Notification.prototype.show = function () {
    notices.push({title: this.title, body: this.body, at: performance.now()});
  };
  if (process.argv.includes('--hidden-quit')) {
    app.on('will-quit', () => assert.equal(notices.length, 0, 'The notification opt-out must hold through hidden quit'));
  }
}

async function exerciseBackground(window, BrowserWindow, notices, complete) {
  const contents = window.webContents;
  await once(contents, 'did-finish-load');
  window.setContentSize(1280, 900);
  window.focus();
  const root = process.env.OMGUI_SMOKE_ROOT;
  const trayNotice = {title: 'OMGUI is still running in the system tray', body: ''};
  const questionNotice = {title: 'general has a question', body: 'Color: Which color should I use?'};
  const payloads = () => notices.map(({title, body}) => ({title, body}));
  function hide() {
    window.close();
    assert.ok(!window.isVisible(), 'Closing with background mode on must hide the workspace');
  }
  async function closeToTrayFirstTime() {
    assert.equal(notices.length, 0, 'No notification before the first close');
    hide();
    await waitFor(() => notices.length, () => 'First close did not request a tray notice');
    assert.deepEqual(payloads(), [trayNotice]);
  }
  const restart = process.argv.includes('--restart');
  const toggle = enabled => expectPage(contents, `background setting ${enabled}`, ({settings, point, ready}, enabled) => {
    const control = settings?.querySelector('[role="switch"]');
    return ready(control) && (control.checked ?? control.getAttribute('aria-checked') === 'true') === enabled && point(control);
  }, enabled);
  if (process.argv.includes('--hidden-quit')) {
    await expectPage(contents, 'loaded workspace', ({nav, visible}) => visible(nav));
    hide();
    assert.equal(notices.length, 0, 'The opt-out must suppress the first-close tray notice');
    complete();
    require('electron').app.quit();
    return;
  }
  await clickButton(contents, 'Settings', 'nav');
  mouseClick(contents, await toggle(restart));
  await toggle(!restart);
  await screenshot(contents, restart ? 'background-off' : 'background-on');
  pressKey(contents, 'Escape');
  await expectPage(contents, 'closed Settings', ({settings}) => !settings);
  if (restart) {
    await clickButton(contents, 'Open in a window', {pane: 'sidebar'});
    const child = await waitFor(() => BrowserWindow.getAllWindows().find(other => other !== window),
      () => 'Sidebar did not detach');
    await expectPage(child.webContents, 'detached sidebar', ({button, ready}) => ready(button('Return to workspace')));
    window.close();
    assert.ok(!window.isVisible() && child.isVisible());
    assert.equal(notices.length, 0, 'Closing with background mode off must not announce a tray');
    complete();
    child.close();
    return;
  }
  await selectSession(contents, orchard, station, {title: backgroundSessionTitle});
  const approval = keyboardApprovals[0];
  await typeMessage(contents, approval.prompt);
  pressKey(contents, 'Enter');
  await waitFor(async () => (await protocolFrames()).some(frame => frame.method === 'turn/start'),
    () => 'Missing running turn');
  await closeToTrayFirstTime();
  await writeFile(join(root, approval.id), '');
  const pending = () => expectPage(contents, 'one pending decision', ({button, transcript, ready}, command) =>
    transcript.innerText.split(command).length === 2 && ready(button('Deny', transcript)), approval.command);
  await pending();
  await waitFor(() => notices[1], () => 'Hidden approval did not request a notification');
  await childRun('Second launch', process.execPath, [script, '--second-launch'], process.env, 8000);
  await waitFor(() => window.isVisible(), () => 'Second launch did not restore the workspace');
  await pending();
  assert.equal(BrowserWindow.getAllWindows().length, 1);
  assert.ok(!(await protocolFrames()).some(frame => frame.id === approval.id));
  await screenshot(contents, 'background-reopened');
  await clickButton(contents, 'Allow once', 'transcript');
  await expectPage(contents, 'completed turn after explicit approval', ({hasMessage}) =>
    hasMessage('The sample folder was approved.'));
  mouseClick(contents, await expectPage(contents, 'composer after approval', ({composer, point}) => point(composer)));
  await typeMessage(contents, backgroundTurn.prompt);
  await clickButton(contents, 'Send', 'main');
  await expectPage(contents, 'survey started', ({hasMessage}, reply) => hasMessage(reply), backgroundTurn.reply);
  hide();
  const beforeQuestion = notices.length;
  assert.equal(beforeQuestion, 2, 'Only the first tray close and the approval should have notified so far');
  const releasedAt = performance.now();
  await writeFile(join(root, backgroundQuestion.release), '');
  const question = await waitFor(() => notices[beforeQuestion],
    () => 'Hidden Codex question did not request a notification');
  assert.ok(!window.isVisible(), 'The question must notify before reopening the workspace');
  const trayPayloads = () => payloads().filter(({title}) => title === trayNotice.title);
  function assertNotices() {
    assert.deepEqual(trayPayloads(), [trayNotice], 'Subsequent closes must not repeat the tray notice');
    assert.deepEqual(payloads().slice(beforeQuestion), [questionNotice], 'Only one exact question notice should be recorded');
  }
  assertNotices();
  await writeFile(join(root, backgroundQuestion.releaseProgress), '');
  const pendingQuestion = () => expectPage(contents, 'one pending color question after further survey traffic',
    ({button, hasMessage, ready, transcript}, text, progress) =>
      hasMessage(progress) && transcript.innerText.split(text).length === 2 && ready(button('Skip question', transcript)),
    backgroundQuestion.text, backgroundQuestion.progress);
  await pendingQuestion();
  await childRun('Reopen pending question', process.execPath, [script, '--second-launch'], process.env, 8000);
  await waitFor(() => window.isVisible(), () => 'Workspace with a pending question did not reopen');
  await pendingQuestion();
  assertNotices();
  assert.ok(!(await protocolFrames()).some(frame => frame.id === backgroundQuestion.id));
  await screenshot(contents, 'background-question');
  await clickButton(contents, 'Skip question', 'transcript');
  await waitFor(async () => (await protocolFrames()).some(frame => frame.id === backgroundQuestion.id),
    () => 'Explicit Skip question did not reach Codex');
  hide();
  await writeFile(join(root, backgroundTurn.release), '');
  const finished = () => expectPage(contents, 'one survey completion', ({transcript}, reply) =>
    transcript.innerText.split(reply).length === 2, backgroundTurn.finished);
  await finished();
  await childRun('Reopen completed work', process.execPath, [script, '--second-launch'], process.env, 8000);
  await waitFor(() => window.isVisible(), () => 'Survey workspace did not reopen');
  await finished();
  assertNotices();
  await clickButton(contents, 'Settings', 'nav');
  const trayCount = trayPayloads().length;
  console.log(`Desktop background notifications: ${trayCount} tray hint, ${beforeQuestion - trayCount} approval, ` +
    `${notices.length - beforeQuestion} question; fixture release to intercepted show(): ${(question.at - releasedAt).toFixed(1)} ms`);
  complete();
  await clickButton(contents, 'Quit app', 'settings');
}

export async function verify({fixture, journal, open, env, root}) {
  delete env.OMGUI_NO_SYSTEM_NOTIFICATIONS;
  await fixture();
  await journal();
  await open({timeout: 30_000});
  const frames = await protocolFrames(root);
  assert.deepEqual(frames.filter(frame => frame.method === 'turn/start').map(frame => frame.params.input[0].text),
    [keyboardApprovals[0].prompt, backgroundTurn.prompt]);
  assert.equal(frames.filter(frame => frame.event === 'stdin-closed').length, 1);
  assert.deepEqual(frames.filter(frame => frame.id === keyboardApprovals[0].id).map(frame => frame.result),
    [{decision: 'accept'}], 'Only the explicit Allow once should reach the harness');
  assert.deepEqual(frames.filter(frame => frame.id === backgroundQuestion.id).map(frame => frame.result),
    [{answers: {color: {answers: []}}}], 'Only the explicit Skip question should reach the harness');
  env.OMGUI_NO_SYSTEM_NOTIFICATIONS = '1';
  await open({flags: ['--hidden-quit'], timeout: 15_000});
  delete env.OMGUI_NO_SYSTEM_NOTIFICATIONS;
  await open({flags: ['--restart'], timeout: 15_000});
}

export async function run({window, complete, electron: {BrowserWindow}}) {
  return exerciseBackground(window, BrowserWindow, notices, complete);
}
