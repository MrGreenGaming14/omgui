import assert from 'node:assert/strict';
import {createInterface} from 'node:readline';
import {setTimeout as delay} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';

const commandPrompt = 'Check the orchard irrigation lines';
const filePrompt = 'Write the orchard checklist and add a pressure check';

// Replay omp RPC frames at the process boundary. The adapter, journal, IPC,
// transcript polling and renderer all run as they do in the desktop app.
async function serve() {
  if (!process.argv.includes('rpc-ui')) { console.log('omp 19.0.0'); return; }
  const emit = frame => console.log(JSON.stringify(frame));
  const text = value => ({content: [{type: 'text', text: value}]});
  const tool = (type, toolName, fields) => emit({type, toolName, toolCallId: toolName, ...fields});
  const update = event => emit({type: 'message_update', message: {role: 'assistant'}, assistantMessageEvent: {contentIndex: 0, ...event}});
  async function file(name, args, chunks) {
    const block = {type: 'toolCall', id: name, name, arguments: {}};
    update({type: 'toolcall_start', block});
    for (const delta of chunks) { update({type: 'toolcall_delta', delta}); await delay(850); }
    if (name === 'edit') {
      tool('tool_stream_update', name, {update: {streaming: true, files: [{
        path: 'orchard.md', diff: ' 1 # Irrigation checklist\n 2 - Inspect both valves\n+3 - Record manifold pressure\n 4 - Log water use',
      }]}});
      await delay(1100);
    }
    update({type: 'toolcall_end', toolCall: {...block, arguments: args}});
    tool('tool_execution_start', name, {args});
    await delay(600);
    tool('tool_execution_end', name, {result: text('Updated orchard.md')});
  }
  emit({type: 'ready', protocolVersion: 1, supportedProtocolVersions: [1, 2], maxFrameBytes: 1048576});
  for await (const line of createInterface({input: process.stdin, crlfDelay: Infinity})) {
    const {id, type, message} = JSON.parse(line);
    const answer = data => emit({type: 'response', id, command: type, success: true, data});
    if (type === 'negotiate_protocol') answer({protocolVersion: 2});
    else if (type === 'get_state') answer({sessionId: 'orchard-tools', isStreaming: false});
    else if (type === 'prompt' && message !== '/rename') {
      answer({agentInvoked: true});
      emit({type: 'agent_start'});
      emit({type: 'message_start', message: {role: 'user', content: message}});
      if (message === commandPrompt) {
        tool('tool_execution_start', 'bash', {args: {command: './check-irrigation --beds east,west'}});
        let output = '';
        for (const line of ['Checking manifold pressure…', 'East beds: 24 PSI', 'West beds: 23 PSI', 'All valves passed.']) {
          await delay(900);
          output += `${line}\n`;
          tool('tool_execution_update', 'bash', {partialResult: text(output)});
        }
        await delay(700);
        tool('tool_execution_end', 'bash', {result: text(output)});
      } else {
        assert.equal(message, filePrompt);
        const prefix = '{"path":"orchard.md","content":"';
        const chunks = [prefix + '# Irrigation checklist', '\\n- Inspect both valves', '\\n- Log water use"}'];
        await file('write', JSON.parse(chunks.join('')), chunks);
        const patch = '*** Begin Patch\n[orchard.md#A204]\nPUT >2:\n+- Record manifold pressure\n*** End Patch';
        const args = {input: patch};
        const encoded = JSON.stringify(args);
        const split = encoded.indexOf('+-');
        await file('edit', args, [encoded.slice(0, split), encoded.slice(split, encoded.indexOf('*** End')), encoded.slice(encoded.indexOf('*** End'))]);
      }
      emit({type: 'prompt_result', id, status: 'completed', agentInvoked: true});
    } else if (type === 'prompt') answer({agentInvoked: false});
    else answer({});
  }
}

export async function exerciseLiveTools(window, mode, {expectPage, typeMessage, pressKey}) {
  const contents = window.webContents;
  await expectPage(contents, 'the available omp harness', ({harness, ready}) => ready(harness) && /omp/i.test(harness.innerText));
  await typeMessage(contents, mode === 'command' ? commandPrompt : filePrompt);
  await expectPage(contents, 'a ready Send action after the model catalog loads', ({button, main, ready}) => ready(button('Send', main)));
  pressKey(contents, 'Enter');
  const preview = (kind, snippet, absent = '') => expectPage(contents, `${kind} preview: ${snippet}`, ({transcript}, kind, snippet, absent) => {
    const row = transcript?.querySelector(`[data-preview-kind="${kind}"]`);
    return row?.querySelector('[aria-expanded="true"]') && row.innerText.includes(snippet) && (!absent || !row.innerText.includes(absent));
  }, kind, snippet, absent);
  if (mode === 'command') {
    await preview('command', 'Checking manifold pressure', 'East beds:');
    const elapsed = () => expectPage(contents, 'elapsed command time', ({transcript}) => transcript?.querySelector('.transcript-activity-duration')?.textContent);
    const initial = await elapsed();
    await preview('command', 'East beds: 24 PSI', 'All valves passed');
    await expectPage(contents, 'elapsed time advancing with the command still running', ({transcript}, first) => {
      const clock = transcript?.querySelector('[data-status="running"] .transcript-activity-duration');
      return clock && clock.textContent !== first;
    }, initial);
    await preview('command', 'All valves passed.');
  } else {
    await preview('write', '# Irrigation checklist', 'Inspect both valves');
    await preview('write', 'Inspect both valves');
    await preview('edit', 'PUT >2:', 'Record manifold pressure');
    await preview('edit', 'Record manifold pressure');
    await preview('edit', '+3 - Record manifold pressure');
    await expectPage(contents, 'the previous write collapsed', ({transcript}) => !!transcript?.querySelector('[data-preview-kind="write"] [aria-expanded="false"]'));
  }
  await expectPage(contents, 'the completed latest preview', ({transcript}, kind) => !!transcript?.querySelector(`[data-preview-kind="${kind}"][data-status="done"] [aria-expanded="true"]`), mode === 'command' ? 'command' : 'edit');
  if (mode === 'command') {
    const finalTime = () => expectPage(contents, 'a single completed command with its final duration', ({transcript}) => {
      const rows = transcript?.querySelectorAll('[data-preview-kind="command"]');
      return rows?.length === 1 && rows[0].querySelector('.transcript-activity-duration')?.textContent;
    });
    const final = await finalTime();
    await delay(500);
    assert.equal(await finalTime(), final);
  }
  await delay(500);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await serve();
