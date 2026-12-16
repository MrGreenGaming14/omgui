import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {appendFile, mkdir, readdir, readFile, unlink, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';

const lines = 21_000;
const command = `seq 1 ${lines}`;
const prompt = 'Generate a numbered shell log';
const omitted = 'printf "Partial output"';
const omittedTitle = 'Report a bounded preview';
const sessionId = 'offline-shell-replay';
const nativeSession = root => join(root, 'home', `${sessionId}.jsonl`);
const spillDirectory = root => join(root, 'home', sessionId, 'local');
const spill = root => join(spillDirectory(root), '0.log');

async function serve() {
  const session = process.argv.includes('rpc-ui');
  if (!session && !process.argv.includes('rpc')) { console.log('omp 19.0.0'); return; }
  const model = {provider: 'shell-replay', id: 'proof', name: 'Offline shell replay'};
  const root = process.env.OMGUI_SMOKE_ROOT;
  const emit = frame => console.log(JSON.stringify(frame));
  const tool = (type, toolCallId, fields) => emit({type, toolName: 'bash', toolCallId, ...fields});
  const run = async (id, command, intent, text, details) => {
    const content = [{type: 'text', text}];
    tool('tool_execution_start', id, {intent, args: {command}});
    tool('tool_execution_update', id, {partialResult: {content}});
    const message = {role: 'toolResult', toolName: 'bash', toolCallId: id, content, details};
    await appendFile(nativeSession(root), JSON.stringify({
      type: 'message', id, timestamp: new Date().toISOString(), message,
    }) + '\n');
    tool('tool_execution_end', id, {result: {content, details}});
  };
  if (session) await writeFile(nativeSession(root), JSON.stringify({type: 'session', version: 3, id: sessionId}) + '\n');
  emit({type: 'ready', protocolVersion: 1, supportedProtocolVersions: [1, 2], maxFrameBytes: 1048576});
  for await (const line of createInterface({input: process.stdin, crlfDelay: Infinity})) {
    const {id, type, message} = JSON.parse(line);
    const answer = data => emit({type: 'response', id, command: type, success: true, data});
    if (type === 'negotiate_protocol') answer({protocolVersion: 2});
    else if (type === 'get_available_models') answer({models: [model]});
    else if (type === 'get_state') answer({sessionId, sessionFile: nativeSession(root), model, isStreaming: false});
    else if (type === 'prompt' && message !== '/rename') {
      assert.equal(message, prompt);
      answer({agentInvoked: true});
      const full = execFileSync('/usr/bin/seq', ['1', String(lines)], {encoding: 'utf8'});
      await mkdir(spillDirectory(root), {recursive: true, mode: 0o700});
      await writeFile(spill(root), full);
      const preview = full.split('\n').slice(-241).join('\n') + '[Showing the last 240 lines. Full output: local://0.log]';
      emit({type: 'agent_start'});
      emit({type: 'message_start', message: {role: 'user', content: message}});
      await run('saved', command, command, preview, {meta: {truncation: {
        artifactId: '0', direction: 'tail', totalBytes: Buffer.byteLength(full), totalLines: lines,
      }}});
      await run('no-artifact', omitted, omittedTitle, '\x1b[31mRED\x1b[0m / \x1b[32mGREEN\x1b[0m\nPartial output. Full output: local://0.log', {
        meta: {truncation: {direction: 'tail', totalBytes: 1_000, totalLines: 50}},
      });
      emit({type: 'prompt_result', id, status: 'completed', agentInvoked: true});
      emit({type: 'session_settled'});
    } else if (type === 'prompt') answer({agentInvoked: false});
    else answer({});
  }
}

async function actualSpill(root, expected) {
  const dir = join(root, 'omp-sessions');
  const files = (await readdir(dir, {recursive: true})).filter(path => path.endsWith('.jsonl'));
  for (const path of files) {
    const journal = (await readFile(join(dir, path), 'utf8')).split('\n').filter(Boolean).map(line => JSON.parse(line));
    const result = journal.find(entry => entry.type === 'message' && entry.message?.role === 'toolResult' &&
      entry.message.toolName === 'bash' && entry.message.toolCallId === 'shell-output-smoke')?.message;
    if (!result) continue;
    const {artifactId, totalBytes} = result.details.meta.truncation;
    assert.equal(typeof artifactId, 'string');
    assert.match(artifactId, /^(0|[1-9][0-9]*)$/);
    assert.equal(totalBytes, Buffer.byteLength(expected));
    const artifact = join(dir, path.slice(0, -'.jsonl'.length), 'local', `${artifactId}.log`);
    assert.ok(await readFile(artifact, 'utf8') === expected, 'Actual OMP spill must retain every shell line');
    console.log(`Installed OMP BashTool persisted structured spill ${artifactId} with ${totalBytes} bytes.`);
    return artifact;
  }
}

export async function exerciseFullOutput(window, clipboard, {click, clickButton, clickTab, expectPage, press, screenshot, typeMessage, waitFor}) {
  const contents = window.webContents;
  const realOmp = process.env.OMGUI_SMOKE_REAL_OMP === '1';
  const scheme = process.argv.includes('--dark') ? 'dark' : 'light';
  await expectPage(contents, `the ${scheme} workspace with OMP available`, ({harness, ready}, scheme) =>
    document.documentElement.dataset.theme === scheme && ready(harness) && /omp/i.test(harness.innerText), scheme);
  await click(contents, 'an enabled OMP model picker', ({sessionPicker}) => sessionPicker('Model'), {
    until: ({visible}) => [...document.querySelectorAll('[role="option"]')].some(visible),
  });
  await click(contents, 'the offline shell model', ({visible}) =>
    [...document.querySelectorAll('[role="option"]')].find(option =>
      visible(option) && option.innerText.includes('Offline shell replay')), {
    until: ({ready, composer}) => ready(composer),
  });
  await click(contents, 'the composer after choosing the offline shell model', ({composer}) => composer, {
    until: ({composer}) => document.activeElement === composer,
  });
  await typeMessage(contents, prompt, {until: ({button, main, ready}) => ready(button('Send', main))});
  await press(contents, 'Enter', {in: ({composer}) => composer, until: ({hasMessage}, text) => hasMessage(text), untilArgs: [prompt]});

  const copyLabel = 'Copy full output';
  function observeRow({button, point, transcript, visible}, surface, title, check, label) {
    const panel = surface === 'chat' ? transcript : document.querySelector('section[aria-label="Background Jobs"]');
    const isChat = surface === 'chat';
    const row = [...(panel?.querySelectorAll(isChat ? '.transcript-activity[data-kind="command"]' : '.activity-card') ?? [])]
      .find(node => visible(node) && (isChat
        ? node.querySelector('.transcript-activity-trigger')?.innerText.startsWith(`Ran ${title}`)
        : node.querySelector('.activity-title')?.innerText === title));
    if (!row) return false;
    if (check === 'expand' || check === 'expanded') {
      const trigger = isChat ? row.querySelector('.transcript-activity-trigger') : button('Expand output', row);
      const expanded = isChat ? trigger?.getAttribute('aria-expanded') === 'true' : !!button('Collapse output', row);
      return expanded || check === 'expand' && point(trigger);
    }
    if (check === 'click') return point(button(label, row));
    if (check === 'status') return [...row.querySelectorAll('[role="status"]')].some(node => node.innerText === label);
    if (check === 'unavailable') {
      const output = row.querySelector(isChat ? '.transcript-activity-preview-output' : '.activity-output-pre');
      if (!output || output.textContent.includes('\x1b') || !output.textContent.includes('RED / GREEN')) return false;
      const walker = document.createTreeWalker(output, NodeFilter.SHOW_TEXT);
      const colors = new Map();
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        if (node.data === 'RED' || node.data === 'GREEN') {
          colors.set(node.data, getComputedStyle(node.parentElement).webkitTextFillColor);
        }
      }
      return colors.size === 2 && colors.get('RED') !== colors.get('GREEN') &&
        row.innerText.includes('Partial output. Full output: local://0.log') &&
        row.innerText.includes('redirect its output to a file') && !button(label, row);
    }
    const preview = row.querySelector(isChat ? '.transcript-activity-preview-output' : '.activity-output-pre');
    const visibleLines = preview?.textContent.split('\n');
    return visible(preview) && preview.textContent.includes('local://') &&
      visibleLines.some(line => /^\d+$/.test(line)) && !visibleLines.includes('10000');
  }
  const checkRow = (surface, title, check, label) => expectPage(contents, `${surface} ${title}: ${check} ${label ?? ''}`,
    observeRow, surface, title, check, label ?? null);
  const expand = async (surface, title) => {
    if (await checkRow(surface, title, 'expand') !== true) {
      await click(contents, `expand ${surface} ${title}`, observeRow, {
        args: [surface, title, 'expand'], until: observeRow, untilArgs: [surface, title, 'expanded'],
      });
    }
  };
  const clickCopy = (surface, status) => click(contents, `${surface} ${copyLabel}`, observeRow, {
    args: [surface, command, 'click', copyLabel], until: observeRow, untilArgs: [surface, command, 'status', status],
  });
  const expected = Array.from({length: lines}, (_, i) => `${i + 1}\n`).join('');
  const sentinel = 'Isolated desktop smoke clipboard';
  const copy = async surface => {
    await clipboard.writeText(sentinel);
    await clickCopy(surface, 'Full output copied.');
    const copied = await clipboard.readText();
    assert.equal(copied.split('\n')[9_999], '10000', `${surface}: line 10000 is beyond the preview`);
    assert.ok(copied === expected, `${surface}: the entire ${lines}-line clipboard must match the shell output`);
    await screenshot(contents, `shell-output-${scheme}-${surface}`);
  };

  await expand('chat', command);
  await checkRow('chat', command, 'preview');
  const root = process.env.OMGUI_SMOKE_ROOT;
  const artifact = realOmp ? await waitFor(() => actualSpill(root, expected),
    () => 'Installed OMP did not persist the shell tool result in its isolated native session') : spill(root);
  await copy('chat');
  if (!realOmp) {
    await expand('chat', omittedTitle);
    await checkRow('chat', omittedTitle, 'unavailable', copyLabel);
  }

  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Background Jobs', 'menu');
  await expand('jobs', command);
  await checkRow('jobs', command, 'preview');
  await copy('jobs');
  if (!realOmp) {
    await expand('jobs', omitted);
    await checkRow('jobs', omitted, 'unavailable', copyLabel);
  }

  await unlink(artifact);
  await clipboard.writeText(sentinel);
  for (const surface of ['jobs', 'chat']) {
    if (surface === 'chat') await clickTab(contents, surface);
    await expand(surface, command);
    await clickCopy(surface, 'Full output is unavailable. If you rerun the command, redirect its output to a file.');
    assert.equal(await clipboard.readText(), sentinel, `${surface}: an expired artifact must not replace the clipboard`);
  }
  console.log(`Production Electron ${scheme}: transcript and Jobs copied ${lines} lines including line 10000; ${realOmp ? 'deleted artifact' : 'unbound and deleted artifacts'} did not copy.`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await serve();
