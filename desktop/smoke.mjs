import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {dirname, extname, join, resolve} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';
import {approvalId, approvalTurn, interruptTurn, orchard, protocolLog, seedInterruptTurn, station} from './smoke-codex.mjs';

const require = createRequire(import.meta.url);
const script = fileURLToPath(import.meta.url);
const desktop = dirname(script);
const renderer = new URL('./dist/renderer/index.html', import.meta.url);
const appData = () => join(process.env.XDG_DATA_HOME, 'omgui');

async function childRun(name, executable, args, env, timeout) {
  const child = spawn(executable, args, {cwd: desktop, env, stdio: 'inherit'});
  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    child.kill('SIGKILL');
  }, timeout);
  try {
    const [code, signal] = await once(child, 'close');
    assert.ok(!timedOut, `${name} timed out`);
    assert.equal(code, 0, `${name} failed (${signal ?? `exit ${code}`})`);
  } finally {
    clearTimeout(timer);
  }
}

const shellQuote = text => `'${text.replaceAll("'", "'\\''")}'`;

async function launch() {
  assert.equal(process.platform, 'linux', 'The isolated desktop smoke uses Linux (run under Xvfb)');
  // The installed distribution is a prerequisite; requiring Electron's npm
  // entry instead could download it when the local binary is missing.
  const electronPackage = dirname(require.resolve('electron'));
  const executable = (await readFile(join(electronPackage, 'path.txt'), 'utf8')).trim();
  const temporary = await mkdtemp(join(tmpdir(), 'omgui-desktop-smoke-'));
  try {
    const root = await realpath(temporary);
    // Do not inherit a user's credentials, harness overrides, PATH, or profile.
    const env = {
      OMGUI_SMOKE_ROOT: root,
      PATH: join(root, 'bin'),
      HOME: join(root, 'home'),
      TMPDIR: join(root, 'tmp'),
      XDG_DATA_HOME: join(root, 'data'),
      XDG_CONFIG_HOME: join(root, 'config'),
      XDG_CACHE_HOME: join(root, 'cache'),
      XDG_RUNTIME_DIR: join(root, 'runtime'),
      // Force the application's normal scratch-file identity fallback. An
      // unset bus address can autolaunch against the display's user session.
      DBUS_SESSION_BUS_ADDRESS: `unix:path=${join(root, 'no-session-bus')}`,
      DBUS_SYSTEM_BUS_ADDRESS: `unix:path=${join(root, 'no-system-bus')}`,
    };
    for (const key of ['DISPLAY', 'XAUTHORITY', 'LANG', 'LC_ALL']) {
      if (process.env[key]) env[key] = process.env[key];
    }
    if (process.env.OMGUI_SCREENSHOT) env.OMGUI_SCREENSHOT = resolve(process.env.OMGUI_SCREENSHOT);
    await Promise.all(['bin', 'home', 'tmp', 'data', 'config', 'cache', 'runtime', 'electron', 'orchard', 'station']
      .map(name => mkdir(join(root, name), {mode: 0o700})));
    const fixture = fileURLToPath(new URL('./smoke-codex.mjs', import.meta.url));
    await Promise.all([
      symlink(process.execPath, join(env.PATH, 'node')),
      writeFile(join(env.PATH, 'codex'), `#!/bin/sh\nexec ${shellQuote(process.execPath)} ${shellQuote(fixture)} "$@"\n`, {mode: 0o700}),
    ]);
    await childRun('Native journal seed', process.execPath, [script, '--seed'], env, 8_000);
    await writeFile(protocolLog(root), '');
    await childRun('Desktop workspace smoke', join(electronPackage, 'dist', executable), [
      '--disable-background-networking', script,
    ], {...env, LP_NUM_THREADS: '1'}, 25_000);
    const frames = await protocolFrames(root);
    const resumed = frames.filter(frame => frame.method === 'thread/resume').map(frame => frame.params.threadId);
    const stopped = frames.filter(frame => frame.event === 'stdin-closed').map(frame => frame.threadId);
    assert.deepEqual(stopped.sort(), resumed.sort(), 'Desktop quit must close both resumed harnesses');
    console.log('Desktop smoke passed: stored chats, draft isolation, resume, interrupt, approval denial, streamed reply, wide/compact navigation, and harness shutdown');
  } finally {
    await rm(temporary, {recursive: true, force: true});
  }
}

async function waitFor(check, describe) {
  const deadline = performance.now() + 5_000;
  while (performance.now() < deadline) {
    const result = await check();
    if (result) return result;
    await delay(25);
  }
  assert.fail(await describe());
}

async function protocolFrames(root = process.env.OMGUI_SMOKE_ROOT) {
  const lines = (await readFile(protocolLog(root), 'utf8')).trim();
  return lines ? lines.split('\n').map(line => JSON.parse(line)) : [];
}

async function seed() {
  const root = process.env.OMGUI_SMOKE_ROOT;
  assert.ok(root, 'Seed only through npm run smoke');
  const native = require('./native/omgui_app.node');
  const data = appData();
  async function expectReply(id, text, working, status) {
    let transcript;
    await waitFor(async () => {
      transcript = JSON.parse(await native.transcript(data, id));
      return transcript.working === working && (status === undefined || transcript.status === status) &&
        transcript.messages.some(message => message.role === 'assistant' && message.text.includes(text));
    }, () => `Native transcript never showed ${JSON.stringify(text)} (working=${working}): ${JSON.stringify(transcript)}`);
  }
  try {
    const orchardId = await native.startSession(data, 'codex', join(root, 'orchard'));
    const stationId = await native.startSession(data, 'codex', join(root, 'station'));
    assert.ok(orchardId && stationId && orchardId !== stationId);
    await native.send(data, orchardId, orchard.prompt);
    await expectReply(orchardId, orchard.reply, false);
    await native.send(data, stationId, station.prompt);
    await expectReply(stationId, station.reply, false);
    await native.send(data, stationId, seedInterruptTurn.prompt);
    await expectReply(stationId, seedInterruptTurn.reply, true);
    await native.interrupt(data, stationId);
    await expectReply(stationId, seedInterruptTurn.reply, false, 'Interrupted');
    const frames = await protocolFrames();
    assert.deepEqual(frames.filter(frame => frame.method === 'thread/start').map(frame => frame.params.cwd), [
      join(root, 'orchard'), join(root, 'station'),
    ]);
    assert.equal(frames.filter(frame => frame.method === 'turn/interrupt').length, 1);
  } finally {
    await native.shutdown(data);
  }
  assert.equal((await protocolFrames()).filter(frame => frame.event === 'stdin-closed').length, 2,
    'Native shutdown must close both harnesses');
}

// Page code only locates controls and observes state. Clicks and typing travel
// through Chromium's input path, not through injected calls to window.omgui.
function inPage(action, args) {
  const visible = element => element?.getClientRects().length > 0 &&
    getComputedStyle(element).visibility === 'visible' && !element.closest('[aria-hidden="true"], [inert]');
  const name = element => (element.getAttribute('aria-label') ?? element.innerText).trim();
  const nav = [...document.querySelectorAll(':is(nav, [role="navigation"])[aria-label="Sessions"]')].find(visible);
  const dialog = document.querySelector('dialog[open][aria-label="Sessions"]');
  const main = document.querySelector('main, [role="main"]');
  const button = (title, scope = document) => [...(scope?.querySelectorAll('button') ?? [])]
    .find(element => visible(element) && name(element) === title);
  const composer = main?.querySelector('textarea[aria-label="Message"]');
  const harness = main?.querySelector('select[aria-label="Harness"]');
  const transcript = main?.querySelector('[role="log"][aria-label="Transcript"]');
  const hasMessage = text => visible(transcript) && transcript.innerText.includes(text);
  const headingIs = title => [...(main?.querySelectorAll('h1, [role="heading"][aria-level="1"]') ?? [])]
    .some(element => visible(element) && name(element) === title);
  const ready = element => visible(element) && !element.disabled && element.getAttribute('aria-disabled') !== 'true';
  return action({button, composer, dialog, harness, hasMessage, headingIs, main, nav, ready, transcript, visible}, ...args);
}

function evaluate(contents, action, ...args) {
  return contents.executeJavaScript(`(${inPage})(${action}, ${JSON.stringify(args)})`);
}

function expectPage(contents, description, action, ...args) {
  return waitFor(() => evaluate(contents, action, ...args), async () => {
    const text = await contents.executeJavaScript('document.body.innerText');
    return `Expected ${description}; renderer displayed:\n${text}`;
  });
}

async function clickButton(contents, title, scope) {
  const point = await expectPage(contents, `a clickable ${JSON.stringify(title)} button`, (page, label, region) => {
    const target = page.button(label, region ? page[region] ?? null : document);
    if (!page.ready(target)) return null;
    const rect = target.getBoundingClientRect();
    const x = Math.round(rect.left + rect.width / 2);
    const y = Math.round(rect.top + rect.height / 2);
    return target.contains(document.elementFromPoint(x, y)) ? {x, y} : null;
  }, title, scope ?? null);
  contents.sendInputEvent({type: 'mouseDown', button: 'left', clickCount: 1, ...point});
  contents.sendInputEvent({type: 'mouseUp', button: 'left', clickCount: 1, ...point});
}

async function typeMessage(contents, text) {
  await expectPage(contents, 'a focused, enabled Message composer',
    ({composer, ready}) => ready(composer) && document.activeElement === composer);
  await contents.insertText(text);
  await expectPage(contents, 'typed text in the composer', ({composer}, value) => composer.value === value, text);
}

async function selectSession(contents, entry, other, {compact = false, expected = entry.reply} = {}) {
  if (compact) await clickButton(contents, 'Sessions', 'main');
  await expectPage(contents, `the ${entry.prompt} sidebar entry`, ({button, dialog, nav, ready, visible}, title, compact) =>
    nav && (!compact || visible(dialog) && dialog.contains(nav)) && ready(button(title, nav)), entry.prompt, compact);
  await clickButton(contents, entry.prompt, 'nav');
  await expectPage(contents, `${entry.prompt} shown with no messages from the other session`,
    ({button, composer, dialog, hasMessage, headingIs, nav, ready, visible}, title, expected, excluded, compact) =>
      headingIs(title) && hasMessage(title) && hasMessage(expected) && !hasMessage(excluded) &&
      ready(composer) && document.activeElement === composer &&
      (compact ? !visible(nav) && !visible(dialog) : nav && button(title, nav)?.getAttribute('aria-current') === 'true'),
    entry.prompt, expected, other.reply, compact);
}

async function viewport(window, width, height, compact) {
  window.setContentSize(width, height);
  await expectPage(window.webContents, `${width}×${height} workspace layout without overflow`,
    ({button, composer, main, nav, transcript, visible}, width, height, compact) => {
      if (innerWidth !== width || innerHeight !== height || document.documentElement.scrollWidth > width) return false;
      if (!visible(composer) || !visible(transcript)) return false;
      if (compact ? !visible(button('Sessions', main)) : !visible(nav)) return false;
      const chat = transcript.getBoundingClientRect();
      const input = composer.getBoundingClientRect();
      return chat.width > 0 && chat.height > 0 && chat.left >= 0 && chat.right <= width && chat.bottom <= input.top + 1 &&
        input.left >= 0 && input.right <= width && input.bottom <= height &&
        (compact || nav.getBoundingClientRect().right <= chat.left + 1);
    }, width, height, compact);
}

async function screenshot(contents, variant) {
  const target = process.env.OMGUI_SCREENSHOT;
  if (!target) return;
  const suffix = extname(target);
  const path = variant ? `${target.slice(0, target.length - suffix.length)}-${variant}${suffix || '.png'}` : target;
  const image = await contents.capturePage();
  assert.ok(!image.isEmpty(), `Chromium returned no screenshot for ${path}`);
  await mkdir(dirname(path), {recursive: true});
  await writeFile(path, image.toPNG());
}

async function exercise(window) {
  const contents = window.webContents;
  await once(contents, 'did-finish-load');
  assert.equal(contents.getURL(), renderer.href);
  window.focus();
  contents.focus();
  window.setContentSize(1280, 800);

  await selectSession(contents, orchard, station);
  await viewport(window, 1280, 800, false);
  await selectSession(contents, station, orchard);
  assert.deepEqual(await protocolFrames(), [], 'Reading stored transcripts must not launch a harness');

  await typeMessage(contents, interruptTurn.prompt);
  await expectPage(contents, 'Send to be enabled before submitting with Enter', ({button, main, ready}) => ready(button('Send', main)));
  contents.sendInputEvent({type: 'keyDown', keyCode: 'Enter'});
  contents.sendInputEvent({type: 'keyUp', keyCode: 'Enter'});
  await expectPage(contents, 'a live reply and enabled Interrupt', ({button, hasMessage, main, ready}, prompt, reply) =>
    hasMessage(prompt) && hasMessage(reply) && ready(button('Interrupt', main)), interruptTurn.prompt, interruptTurn.reply);
  await clickButton(contents, 'Interrupt', 'main');
  await expectPage(contents, 'the interrupted turn to return to idle', ({button, composer, hasMessage, main, ready, visible}, reply) =>
    hasMessage(reply) && ready(composer) && !button('Interrupt', main) &&
    [...main.querySelectorAll('[role="status"]')].some(status => visible(status) && status.textContent.trim() === 'Interrupted'),
    interruptTurn.reply);
  const interrupted = await protocolFrames();
  const stationResume = interrupted.find(frame => frame.method === 'thread/resume');
  assert.equal(stationResume?.params.cwd, join(process.env.OMGUI_SMOKE_ROOT, 'station'));
  assert.equal(interrupted.find(frame => frame.method === 'turn/start')?.params.input[0].text, interruptTurn.prompt);
  assert.equal(interrupted.find(frame => frame.method === 'turn/interrupt')?.params.threadId, stationResume.params.threadId);

  await clickButton(contents, 'New session', 'nav');
  await expectPage(contents, 'the new workspace with Codex available, an enabled Start session, and no old transcript',
    ({button, composer, harness, hasMessage, headingIs, main, ready}, oldReply) =>
      headingIs('New session') && ready(harness) && [...harness.options].some(option => option.value === 'codex') &&
      ready(button('Start session', main)) && ready(composer) && document.activeElement === composer && !hasMessage(oldReply),
    station.reply);
  await typeMessage(contents, 'An unsent draft for a new workspace');
  await selectSession(contents, orchard, station);
  await expectPage(contents, 'a clean saved-session composer after leaving the New draft', ({composer}) => composer.value === '');
  await clickButton(contents, 'New session', 'nav');
  await expectPage(contents, 'the independent New draft to be restored',
    ({composer}, draft) => document.activeElement === composer && composer.value === draft,
    'An unsent draft for a new workspace');
  await selectSession(contents, orchard, station);

  await typeMessage(contents, approvalTurn.prompt);
  await expectPage(contents, 'Send to be enabled', ({button, main, ready}) => ready(button('Send', main)));
  await clickButton(contents, 'Send', 'main');
  await expectPage(contents, 'a streamed reply and actual command approval, before the turn is complete',
    ({button, hasMessage, ready, transcript}, prompt, partial, command, remainder) =>
      hasMessage(prompt) && hasMessage(partial) && !hasMessage(remainder.trim()) &&
      hasMessage(command) && ready(button('Deny', transcript)),
    approvalTurn.prompt, approvalTurn.partial, approvalTurn.command, approvalTurn.remainder);
  await clickButton(contents, 'Deny', 'transcript');
  await expectPage(contents, 'the completed reply, resolved approval, and cleared composer',
    ({button, composer, hasMessage, main, ready, transcript}, partial, remainder) =>
      hasMessage(partial) && hasMessage(remainder.trim()) &&
      !button('Deny', transcript) && !button('Interrupt', main) && ready(composer) && composer.value === '',
    approvalTurn.partial, approvalTurn.remainder);
  const replied = (await protocolFrames()).slice(interrupted.length);
  const orchardResume = replied.find(frame => frame.method === 'thread/resume');
  assert.equal(orchardResume?.params.cwd, join(process.env.OMGUI_SMOKE_ROOT, 'orchard'));
  assert.equal(replied.find(frame => frame.method === 'turn/start')?.params.input[0].text, approvalTurn.prompt);
  assert.deepEqual(replied.find(frame => frame.id === approvalId)?.result, {decision: 'decline'});
  await screenshot(contents);

  await viewport(window, 620, 740, true);
  await selectSession(contents, station, orchard, {compact: true});
  await selectSession(contents, orchard, station, {compact: true, expected: approvalTurn.remainder.trim()});
  await viewport(window, 620, 740, true);
  await screenshot(contents, 'compact');
}

function runInElectron() {
  const {app} = require('electron');
  const fail = error => {
    console.error(error);
    app.exit(1);
  };
  try {
    const root = process.env.OMGUI_SMOKE_ROOT;
    assert.ok(root, 'Run the smoke with npm run smoke from an isolated display');
    app.disableHardwareAcceleration();
    const profile = join(root, 'electron');
    app.setPath('userData', profile);
    app.setPath('sessionData', profile);
    // Keep the real renderer request filter, and enforce offline Chromium too.
    app.on('session-created', session => session.enableNetworkEmulation({offline: true}));
    let completed = false;
    app.on('before-quit', () => {
      if (!completed) fail(new Error('Desktop quit before the smoke completed'));
    });
    app.once('browser-window-created', (_event, window) => {
      void exercise(window).then(() => {
        completed = true;
        app.quit();
      }, async error => {
        try {
          await screenshot(window.webContents, 'failure');
        } catch (captureError) {
          console.error('Unable to capture smoke failure screenshot:', captureError);
        }
        fail(error);
      });
    });
    require('./dist/main.cjs');
  } catch (error) {
    fail(error);
  }
}

if (process.versions.electron) runInElectron();
else if (process.argv[2] === '--seed') await seed();
else await launch();