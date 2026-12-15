import assert from 'node:assert/strict';
import {appendFile, readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {createInterface} from 'node:readline';
import {pathToFileURL} from 'node:url';
import {setTimeout as delay} from 'node:timers/promises';
import {orchard, protocolLog} from './smoke-codex.mjs';

const prompt = 'Delegate the orchard review';
const childTitle = 'Orchard reviewer';
const model = 'fixture/orchard-review';
const first = 'Inspecting the orchard.';
const second = ' The west row is next.';
const root = process.env.OMGUI_SMOKE_ROOT;
const emit = frame => console.log(JSON.stringify(frame));
const log = event => appendFile(join(root, 'interop-events'), `${event}\n`);
let stage = 'startup';

async function delegate(server, args) {
  const url = new URL(server.url);
  assert.ok(url.hostname === '127.0.0.1', 'LOA must be on loopback');
  const headers = {...server.headers, 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream'};
  async function send(method, id, params) {
    stage = method;
    const response = await fetch(url, {
      method: 'POST', headers, signal: AbortSignal.timeout(5_000),
      body: JSON.stringify({jsonrpc: '2.0', id, method, params}),
    });
    assert.ok(response.ok, `${method} returned HTTP ${response.status}`);
    if (response.headers.has('mcp-session-id')) headers['mcp-session-id'] = response.headers.get('mcp-session-id');
    if (id === undefined) { await response.body?.cancel(); return; }
    if (response.headers.get('content-type')?.includes('application/json')) return (await response.json()).result;
    const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
    let text = '';
    try {
      for (;;) {
        const {value, done} = await reader.read();
        if (done) throw new Error(`${method} did not return a result`);
        text += value;
        let newline;
        while ((newline = text.indexOf('\n')) >= 0) {
          const line = text.slice(0, newline);
          text = text.slice(newline + 1);
          if (!line.startsWith('data:')) continue;
          const data = line.slice(5).trim();
          if (!data) continue; // The server primes the SSE stream with an empty event.
          const frame = JSON.parse(data);
          if (frame.id === id) return frame.result;
        }
      }
    } finally { await reader.cancel(); }
  }
  const initialized = await send('initialize', 1, {protocolVersion: '2025-03-26', capabilities: {}, clientInfo: {name: 'interop-smoke', version: '1'}});
  headers['MCP-Protocol-Version'] = initialized.protocolVersion;
  await send('notifications/initialized');
  const result = await send('tools/call', 2, {name: 'delegate', arguments: args});
  assert.ok(result && !result.isError, 'LOA rejected the fixture delegation');
  assert.ok(JSON.parse(result.content[0].text).id, 'LOA must return a real child session ID');
  return result.content[0].text;
}

async function claude(args) {
  if (args.includes('--version')) { console.log('2.1.0 (Claude Code)'); return; }
  const session_id = '11111111-2222-4333-8444-555555555555';
  const mcpFlag = args.indexOf('--mcp-config');
  let loa = mcpFlag === -1 ? undefined : JSON.parse(args[mcpFlag + 1]).mcpServers.loa;
  for await (const line of createInterface({input: process.stdin, crlfDelay: Infinity})) {
    const frame = JSON.parse(line);
    if (frame.type === 'control_request') {
      const request = frame.request;
      if (request.subtype === 'mcp_set_servers') loa = request.servers.loa;
      emit({type: 'control_response', response: {subtype: 'success', request_id: frame.request_id, response:
        request.subtype === 'initialize' ? {current_permission_mode: 'default', commands: [], models: []} : {}}});
      continue;
    }
    if (frame.type !== 'user') continue;
    emit({type: 'system', subtype: 'init', session_id, model: 'fixture/claude'});
    if (JSON.stringify(frame.message.content).includes(prompt)) {
      assert.ok(loa, 'Claude must receive its session MCP registration');
      const input = {task: 'Review orchard rows and keep the session open', title: childTitle, harness: 'omp', access: 'read-only', model, mode: 'async'};
      emit({type: 'assistant', parent_tool_use_id: null, session_id, uuid: 'fixture-call', message: {
        id: 'fixture-call', role: 'assistant', model: 'fixture/claude', content: [{type: 'tool_use', id: 'toolu_orchard', name: 'mcp__loa__delegate', input}],
      }});
      // The HTTP request is made only after the child process emits the actual typed call.
      const content = await delegate(loa, input);
      emit({type: 'user', parent_tool_use_id: null, session_id, uuid: 'fixture-tool-result', message: {
        role: 'user', content: [{type: 'tool_result', tool_use_id: 'toolu_orchard', content, is_error: false}],
      }});
      await log('accepted-delegation');
    }
    emit({type: 'result', subtype: 'success', is_error: false, session_id, user_message_uuid: frame.uuid});
  }
}

async function omp(args) {
  const command = args.slice(0, 2).join(' ');
  if (args.includes('--version')) { console.log('omp 19.4.4'); return; }
  if (args.includes('--help')) { console.log('  --no-tools    load no MCP, extensions or custom tools'); return; }
  if (command === 'config path') { console.log(join(root, 'omp-agent')); return; }
  if (command === 'config list') { console.log('{}'); return; }
  if (command === 'models ls') { console.log('[]'); return; }
  if (command === 'usage --history' && args.includes('--json')) { console.log('{"entries":[]}'); return; }
  const mode = args.indexOf('--mode');
  if (args[mode + 1] === 'text' && args.includes('-p') && args.includes('--no-session')) {
    stage = 'one-shot title';
    assert.ok(args.includes('--no-tools'), 'The one-shot title process must not have tools');
    for await (const _ of process.stdin) {
      // Consume the prompt but return no title, leaving the existing title intact.
    }
    return;
  }
  assert.ok(mode !== -1 && ['rpc', 'rpc-ui'].includes(args[mode + 1]), 'Unexpected omp fixture command');
  stage = 'omp RPC';
  let promptId;
  let streaming;
  const update = (type, fields = {}) => emit({type: 'message_update', messageId: 'reply', message: {role: 'assistant'},
    assistantMessageEvent: {type, contentIndex: 0, ...fields}});
  emit({type: 'ready', protocolVersion: 1, supportedProtocolVersions: [1, 2], maxFrameBytes: 1048576});
  for await (const line of createInterface({input: process.stdin, crlfDelay: Infinity})) {
    const {id, type, message} = JSON.parse(line);
    const answer = data => emit({type: 'response', id, command: type, success: true, data});
    if (type === 'negotiate_protocol') answer({protocolVersion: 2});
    else if (type === 'get_state') answer({sessionId: 'orchard-reviewer', isStreaming: Boolean(promptId)});
    else if (type === 'get_available_models') answer({models: []});
    else if (type === 'prompt' && message === '/rename') answer({agentInvoked: false});
    else if (type === 'prompt') {
      stage = 'delegated prompt';
      assert.ok(args.includes('--no-tools'), 'The child must launch with the enforced read-only policy');
      assert.ok(args[args.indexOf('--approval-mode') + 1] === 'always-ask', 'The child must retain the approval ceiling');
      await writeFile(join(root, 'interop-child-pid'), String(process.pid));
      await log('read-only-child-prompt');
      promptId = id;
      answer({agentInvoked: true});
      emit({type: 'agent_start'});
      update('text_start');
      update('text_delta', {delta: first});
      streaming = new AbortController();
      const signal = streaming.signal;
      void (async () => {
        while (!signal.aborted) {
          if (await readFile(join(root, 'release-interop-delta')).then(() => true, error => {
            if (error.code !== 'ENOENT') throw error;
            return false;
          })) { if (!signal.aborted) update('text_delta', {delta: second}); return; }
          await delay(25);
        }
      })().catch(() => {
        console.error('Interop fixture could not read its transcript release marker');
        process.exitCode = 1;
        process.stdin.destroy();
      });
    } else if (type === 'abort' || type === 'abort_and_restore_queue') {
      streaming?.abort();
      await log('aborted-child');
      answer({steering: [], followUp: []});
      if (promptId) emit({type: 'prompt_result', id: promptId, status: 'aborted', agentInvoked: true});
      promptId = undefined;
    } else answer({});
  }
  streaming?.abort();
}

export async function exerciseInterop(window, {clickButton, expectPage, mouseClick, pressKey, screenshot, typeMessage, waitFor}, dialog) {
  const contents = window.webContents;
  const selectTab = async label => mouseClick(contents, await expectPage(contents, `the ${label} tab`, ({main, button, point}, label) =>
    point(button(label, main.querySelector('nav[aria-label="Delegated sessions"]'))), label));
  mouseClick(contents, await expectPage(contents, 'the parent harness picker', ({harness, point}) => point(harness)));
  mouseClick(contents, await expectPage(contents, 'the available Claude Code option', ({point, visible}) =>
    point([...document.querySelectorAll('[role="option"]')].find(option =>
      visible(option) && option.innerText.trim() === 'Claude Code'))));
  await expectPage(contents, 'Claude Code as the parent harness', ({harness, ready}) => ready(harness) && /Claude Code/.test(harness.innerText));
  mouseClick(contents, await expectPage(contents, 'the Message composer', ({composer, point}) => point(composer)));
  await typeMessage(contents, prompt);
  await expectPage(contents, 'the ready Send action', ({button, main, ready}) => ready(button('Send', main)));
  const delegationStarted = performance.now();
  pressKey(contents, 'Enter');
  await selectTab(childTitle);
  await expectPage(contents, 'the live child and its grant', ({main}, first, second, model) => {
    const panel = main.querySelector('[aria-label="Orchard reviewer"]');
    return panel?.innerText.includes(first) && !panel.innerText.includes(second) && panel.innerText.includes('omp') &&
      panel.innerText.includes('read-only') && panel.innerText.includes(model);
  }, first, second, model);
  const childVisibleMs = performance.now() - delegationStarted;
  await writeFile(join(root, 'release-interop-delta'), '');
  await expectPage(contents, 'live transcript delta without changing the selected parent', ({main}, text) =>
    main.querySelector('[aria-label="Delegated transcript"]')?.innerText.includes(text), first + second);
  await screenshot(contents, 'interop-streaming');
  const pid = Number(await readFile(join(root, 'interop-child-pid'), 'utf8'));
  assert.ok(Number.isSafeInteger(pid) && pid > 0, 'The delegated fixture must record its process ID');
  process.kill(pid, 0); // The child is still alive before Stop.
  const stopStarted = performance.now();
  await clickButton(contents, 'Stop child', 'main');
  await expectPage(contents, 'Stopped and the partial transcript retained', ({main}, first) => {
    const panel = main.querySelector('[aria-label="Orchard reviewer"]');
    return panel?.innerText.includes('Stopped') && panel.innerText.includes(first) && !panel.innerText.includes('Stop child');
  }, first);
  await waitFor(() => {
    try {
      process.kill(pid, 0);
      return false;
    } catch (error) {
      if (error.code === 'ESRCH') return true;
      throw error;
    }
  }, () => 'Stop did not tear down the delegated omp process while the app was open');
  const childStoppedMs = performance.now() - stopStarted;
  await screenshot(contents, 'interop-stopped');
  await selectTab('Parent session');
  await expectPage(contents, 'parent transcript with its own prompt', ({hasMessage}) => hasMessage('Delegate the orchard review'));
  const toggle = await expectPage(contents, 'unfiled child hidden and visibility toggle available', ({point}) => {
    const sidebar = document.querySelector('[aria-label="Session history"]');
    const toggle = [...sidebar?.querySelectorAll('label, [role="checkbox"]') ?? []]
      .find(control => control.textContent.includes('Show delegated sessions') || control.getAttribute('aria-label') === 'Show delegated sessions');
    return !sidebar?.innerText.includes('Orchard reviewer') && point(toggle);
  });
  mouseClick(contents, toggle);
  await expectPage(contents, 'the child is in Recents after enabling the shared filter', () =>
    document.querySelector('[aria-label="Recents"]')?.innerText.includes('Orchard reviewer'));
  await expectPage(contents, 'the tree retains Claude → omp lineage', async () => {
    const sessions = await window.omgui.listSessions();
    const parent = sessions.find(session => session.harness === 'claude-code' && !session.delegated);
    if (!parent) return false;
    const tree = await window.omgui.sessionTree(parent.id);
    const lead = tree.rows.find(row => row.kind === 'session' && row.sessionId === parent.id);
    return lead?.harness === 'Claude Code' && tree.rows.some(row =>
      row.kind === 'session' && row.delegated && row.harness === 'omp' && row.depth > lead.depth);
  });
  const events = await readFile(join(root, 'interop-events'), 'utf8');
  assert.match(events, /accepted-delegation/);
  assert.match(events, /read-only-child-prompt/);
  assert.match(events, /aborted-child/);
  console.log(`Interop timings (one isolated Electron sample): send → child streaming ${childVisibleMs.toFixed(1)} ms; Stop → process exit ${childStoppedMs.toFixed(1)} ms`);

  await clickButton(contents, 'Settings', 'nav');
  await clickButton(contents, 'Interop', 'settings');
  const targetDefault = process.platform === 'linux' ? false : null;
  await expectPage(contents, 'caller permissions and delegation targets off', async (_, expected) => {
    const {harnesses} = await window.omgui.preferencesSettings();
    return ['claude-code', 'codex'].every(id => {
      const row = harnesses.find(row => row.id === id);
      return row?.interopCallerMode === false && row.interopInject === true && row.interopTarget === expected;
    });
  }, targetDefault);
  mouseClick(contents, await expectPage(contents, 'the Codex caller opt-in', ({settings, point}) => {
    for (const control of settings.querySelectorAll('input[role="switch"]')) {
      if (!control.checked && control.getAttribute('aria-disabled') !== 'true') {
        const label = [...control.labels].find(label => label.innerText.includes('Use Codex permissions for delegation'));
        if (label) return point(label);
      }
    }
  }));
  await expectPage(contents, 'the Codex opt-in saved independently', async (_, expected) => {
    const {harnesses} = await window.omgui.preferencesSettings();
    const codex = harnesses.find(row => row.id === 'codex');
    return codex?.interopCallerMode === true && codex.interopInject === true && codex.interopTarget === expected &&
      harnesses.find(row => row.id === 'claude-code')?.interopCallerMode === false;
  }, targetDefault);
  await expectPage(contents, 'the Codex caller opt-in did not enable the target', ({settings}, unavailable) => {
    const controls = [...settings.querySelectorAll('input[role="switch"]')];
    const labelFor = (control, text) => [...control.labels].find(label => label.innerText.includes(text));
    const enabled = controls.some(control => control.checked && labelFor(control, 'Use Codex permissions for delegation'));
    const target = controls.find(control => (control.getAttribute('aria-disabled') === 'true') === unavailable &&
      labelFor(control, 'Allow Codex as a delegation target'));
    if (!enabled || !target || target.checked) return false;
    labelFor(target, 'Allow Codex as a delegation target').scrollIntoView({block: 'center', behavior: 'instant'});
    return settings.getAnimations({subtree: true}).every(animation => animation.playState !== 'running');
  }, targetDefault === null);
  await screenshot(contents, 'interop-settings');
  if (targetDefault === false) {
    const original = dialog.showMessageBox;
    const reviews = [];
    dialog.showMessageBox = async (_window, options) => {
      assert.equal(options.defaultId, 0);
      assert.equal(options.cancelId, 0);
      assert.equal(options.buttons[0], 'Cancel');
      assert.match(options.detail, /outside the project/);
      reviews.push(options.message);
      return {response: reviews.length % 2 === 1 ? 0 : 1, checkboxChecked: false};
    };
    try {
      for (const [id, name] of [['claude-code', 'Claude Code'], ['codex', 'Codex']]) {
        for (const [before, after] of [[false, false], [false, true], [true, false]]) {
          const count = reviews.length;
          mouseClick(contents, await expectPage(contents, `toggle ${name} target`, ({settings, point}, name, before) => {
            for (const input of settings.querySelectorAll('input[role="switch"]')) {
              const label = [...input.labels].find(node => node.innerText.includes(`Allow ${name} as a delegation target`));
              if (label && !input.disabled && input.getAttribute('aria-disabled') !== 'true' && input.checked === before) return point(label);
            }
          }, name, before));
          if (!before) {
            await waitFor(() => reviews.length === count + 1, () => `No review for ${name}`);
            assert.ok(reviews.at(-1).includes(name));
          }
          await expectPage(contents, `${name} target: ${after}`, async (_, id, after) => {
            const {harnesses} = await window.omgui.preferencesSettings();
            const row = harnesses.find(row => row.id === id);
            return row.interopTarget === after && row.interopCallerMode === (id === 'codex') && row.interopInject;
          }, id, after);
          assert.equal(reviews.length, count + Number(!before));
        }
      }
    } finally {
      dialog.showMessageBox = original;
    }
  }
  const agyLabels = ['Inject session tools for Antigravity', 'Use Antigravity permissions for delegation', 'Allow Antigravity as a delegation target'];
  const original = dialog.showMessageBox;
  const reviews = [];
  dialog.showMessageBox = async (_window, options) => {
    assert.equal(options.defaultId, 0);
    assert.equal(options.cancelId, 0);
    assert.equal(options.buttons[0], 'Cancel');
    assert.match(options.detail, /antigravity\.google\/terms/);
    reviews.push(options.message);
    return {response: reviews.length === 1 ? 0 : 1, checkboxChecked: false};
  };
  try {
    for (const [index, expected] of [[0, '000'], [0, '100'], [1, '110'], [2, '111']]) {
      const count = reviews.length;
      mouseClick(contents, await expectPage(contents, agyLabels[index], ({settings, point}, label) => {
        const control = [...settings.querySelectorAll('input[role="switch"]')].find(input =>
          [...input.labels].some(node => node.innerText.includes(label)));
        if (control && !control.checked && !control.disabled && control.getAttribute('aria-disabled') !== 'true') {
          return point([...control.labels].find(node => node.innerText.includes(label)));
        }
      }, agyLabels[index]));
      await waitFor(() => reviews.length === count + 1, () => `No review for ${agyLabels[index]}`);
      await expectPage(contents, `Antigravity opt-ins ${expected}`, async ({settings}, labels, expected) => {
        const {harnesses} = await window.omgui.preferencesSettings();
        const row = harnesses.find(row => row.id === 'antigravity');
        const controls = [...settings.querySelectorAll('input[role="switch"]')];
        return [row.interopInject, row.interopCallerMode, row.interopTarget].map(Number).join('') === expected &&
          labels.every((label, i) => controls.some(input => [...input.labels].some(node => node.innerText.includes(label)) &&
            !input.disabled && input.getAttribute('aria-disabled') !== 'true' && input.checked === (expected[i] === '1'))) &&
          settings.getAnimations({subtree: true}).every(animation => animation.playState !== 'running');
      }, agyLabels, expected);
    }
    assert.match(reviews[2], /Full access/);
    assert.match(reviews[3], /quota/);
    await screenshot(contents, 'antigravity-interop');
  } finally {
    dialog.showMessageBox = original;
  }
  pressKey(contents, 'Escape');

  await clickButton(contents, 'New session', 'nav');
  mouseClick(contents, await expectPage(contents, 'the new session harness picker', ({harness, point}) => point(harness)));
  mouseClick(contents, await expectPage(contents, 'the available Codex option', ({point, visible}) =>
    point([...document.querySelectorAll('[role="option"]')].find(option => visible(option) && option.innerText.trim() === 'Codex'))));
  const openPermissions = async () => mouseClick(contents, await expectPage(contents, 'the Codex permissions picker', ({main, point}) =>
    point([...main.querySelectorAll('.session-settings-slot [role="combobox"]')].find(element =>
      /Auto|Ask|Read only|Full access/.test(element.innerText)))));
  const pick = async label => mouseClick(contents, await expectPage(contents, `the ${label} preset`, ({point, visible}, label) =>
    point([...document.querySelectorAll('[role="option"]')].find(option =>
      visible(option) && option.innerText.split('\n')[0].trim() === label)), label));
  await openPermissions();
  await pick('Full access');
  await expectPage(contents, 'the rendered unsandboxed Full access warning', () => {
    const warning = document.querySelector('dialog[open][aria-label="Allow Full access for Codex?"]');
    return warning?.innerText.includes('outside the workspace') &&
      warning.getAnimations({subtree: true}).every(animation => animation.playState !== 'running');
  });
  await screenshot(contents, 'codex-full-warning');
  await clickButton(contents, 'Cancel');
  await expectPage(contents, 'the default preset unchanged after cancel', ({main}) =>
    [...main.querySelectorAll('.session-settings-slot [role="combobox"]')].some(element => element.innerText.includes('Auto')));
  await openPermissions();
  await pick('Ask');
  mouseClick(contents, await expectPage(contents, 'the Codex composer', ({composer, point}) => point(composer)));
  await typeMessage(contents, orchard.prompt);
  await expectPage(contents, 'the ready Codex Send action', ({button, main, ready}) => ready(button('Send', main)));
  pressKey(contents, 'Enter');
  await expectPage(contents, 'the Codex turn and locked active Ask preset', ({hasMessage, main, ready}, reply) =>
    hasMessage(reply) && [...main.querySelectorAll('.session-settings-slot [role="combobox"]')]
      .some(element => element.innerText.trim() === 'Ask' && !ready(element)), orchard.reply);
  const frames = (await readFile(protocolLog(root), 'utf8')).trim().split('\n').map(line => JSON.parse(line));
  const start = frames.find(frame => frame.method === 'thread/start');
  assert.equal(start?.params.approvalPolicy, 'untrusted');
  assert.equal(start.params.sandbox, 'workspace-write');
  assert.equal(start.params.approvalsReviewer, 'user');
  await screenshot(contents, 'codex-ask-active');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  assert.ok(root, 'Only run this fixture in the isolated desktop smoke');
  const [, , harness, ...args] = process.argv;
  try {
    if (harness === 'claude') await claude(args);
    else if (harness === 'omp') await omp(args);
    else assert.fail('Unknown fixture harness');
  } catch (error) {
    // Input frames and MCP config include session credentials; never print
    // arguments, payloads, or the raw exception from a protocol parser.
    const detail = error instanceof assert.AssertionError ? `: ${error.message}` : '';
    const diagnostic = `Interop fixture failed during ${stage}${detail}`;
    await log(diagnostic);
    console.error(diagnostic);
    process.exitCode = 1;
  }
}
