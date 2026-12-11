import assert from 'node:assert/strict';
import {createInterface} from 'node:readline';
import {setTimeout as delay} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';

const commandPrompt = 'Check the orchard irrigation lines';
const filePrompt = 'Write the orchard checklist and add a pressure check';
const orchardPath = 'orchard.md';
const zones = Array.from({length: 21}, (_, i) => String(i + 1).padStart(2, '0'));
const readings = zones.map((zone, i) => `zone ${zone}: ${23 + i % 3}.${(i * 3) % 10} PSI`).join(' · ');

function rowChunks(rows, perChunk) {
  const chunks = [];
  for (let start = 0; start < rows.length; start += perChunk) {
    chunks.push(`\n${rows.slice(start, start + perChunk).join('\n')}`);
  }
  return chunks;
}

const commandStart = 'Checking';
const commandAppend = ' manifold pressure across all orchard zones…';
const commandLong = `Manifold sensor trace: ${readings}`;
const commandTail = ['East beds: 24 PSI', 'West beds: 23 PSI', 'All valves passed.'];
const commandChunks = [commandStart, commandAppend,
  ...rowChunks(zones.map((zone, i) => `Zone ${zone}: ${23 + i % 3} PSI · valve open`), 3),
  `\n${commandLong}`, ...rowChunks(commandTail, 2)];

const writeStart = '# Irrigation';
const writeAppend = ' checklist for the orchard';
const writeStep = '- Inspect both valves';
const writeLong = `- File the baseline readings: ${readings}`;
const writeTail = '- Log water use in the orchard ledger';
const writeChunks = [writeStart, writeAppend,
  ...rowChunks([writeStep, ...zones.map(zone => `- Inspect the valve and drip lines in zone ${zone}`)], 4),
  `\n${writeLong}`, `\n${writeTail}`];

const editStart = '- Record';
const editAppend = ' manifold pressure before opening the valves';
const editSteps = zones.map(zone => `- Recheck the pressure and flow rate in zone ${zone}`);
const editLong = `- Compare the manifold readings with the baseline: ${readings}`;
const editTail = '- Save the signed pressure report';
const patchEnd = '*** End Patch';
const editChunks = [`*** Begin Patch\n[${orchardPath}#A204]\nCUT 3.=3\nPUT >2:\n+${editStart}`, editAppend,
  ...rowChunks(editSteps.map(line => `+${line}`), 4),
  `\n+${editLong}`, `\n+${editTail}\n${patchEnd}`];
const diffStart = `+3 ${editStart}`;
const diffLong = `+${editSteps.length + 4} ${editLong}`;
const diffTail = `+${editSteps.length + 5} ${editTail}`;
const removedStep = `-3 - Inspect the valve and drip lines in zone ${zones[0]}`;
const diffContext = `${editSteps.length + 6} - Inspect the valve and drip lines in zone ${zones[1]}`;
const diffChunks = [` 1 ${writeStart}${writeAppend}\n 2 ${writeStep}\n${removedStep}\n${diffStart}`, editAppend,
  ...rowChunks(editSteps.map((line, i) => `+${i + 4} ${line}`), 7),
  `\n${diffLong}`, `\n${diffTail}\n ${diffContext}`];

async function stream(chunks, send) {
  let snapshot = '';
  for (const chunk of chunks) {
    snapshot += chunk;
    send(snapshot, chunk);
    await delay(850);
  }
  return snapshot;
}

// Replay omp RPC frames at the process boundary. The adapter, journal, IPC,
// transcript polling and renderer all run as they do in the desktop app.
async function serve() {
  if (!process.argv.includes('rpc-ui')) { console.log('omp 19.0.0'); return; }
  const emit = frame => console.log(JSON.stringify(frame));
  const text = value => ({content: [{type: 'text', text: value}]});
  const tool = (type, toolName, fields) => emit({type, toolName, toolCallId: toolName, ...fields});
  const update = event => emit({type: 'message_update', message: {role: 'assistant'}, assistantMessageEvent: {contentIndex: 0, ...event}});
  async function file(name, chunks, renderedDiff) {
    const block = {type: 'toolCall', id: name, name, arguments: {}};
    update({type: 'toolcall_start', block});
    const isWrite = name === 'write';
    let prefix = isWrite ? `{"path":${JSON.stringify(orchardPath)},"content":"` : '{"input":"';
    const input = await stream(chunks, (_, chunk) => {
      update({type: 'toolcall_delta', delta: prefix + JSON.stringify(chunk).slice(1, -1)});
      prefix = '';
    });
    update({type: 'toolcall_delta', delta: '"}'});
    const args = isWrite ? {path: orchardPath, content: input} : {input};
    const result = text(`Updated ${orchardPath}`);
    if (renderedDiff) {
      const diff = await stream(renderedDiff, diff => tool('tool_stream_update', name, {
        update: {streaming: true, files: [{path: orchardPath, diff}]},
      }));
      result.details = {diff};
    }
    update({type: 'toolcall_end', toolCall: {...block, arguments: args}});
    tool('tool_execution_start', name, {args});
    await delay(600);
    tool('tool_execution_end', name, {result});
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
        await delay(450);
        const output = await stream(commandChunks, snapshot =>
          tool('tool_execution_update', 'bash', {partialResult: text(snapshot)}));
        tool('tool_execution_end', 'bash', {result: text(output)});
      } else {
        assert.equal(message, filePrompt);
        await file('write', writeChunks);
        await file('edit', editChunks, diffChunks);
      }
      emit({type: 'prompt_result', id, status: 'completed', agentInvoked: true});
    } else if (type === 'prompt') answer({agentInvoked: false});
    else answer({});
  }
}

// A DOM observer catches renderer-only tokens between RPC snapshots without
// requiring the external polling loop to land on a frame of the animation.
function trackMidLineReveals(streams) {
  const seen = new Set();
  window.liveToolSmokeReveals = seen;
  const observer = new MutationObserver(() => {
    for (const [kind, part, start, end] of streams) {
      const key = `${kind}:${part}`;
      if (seen.has(key)) continue;
      const lines = document.querySelectorAll(`[data-preview-kind="${kind}"] .transcript-activity-preview-${part} > code`);
      for (const line of lines) {
        const text = line.textContent.trim();
        if (text.length > start.length && text.length < end.length && text.startsWith(start) && end.startsWith(text)) {
          seen.add(key);
          break;
        }
      }
    }
    if (seen.size === streams.length) observer.disconnect();
  });
  observer.observe(document.body, {subtree: true, childList: true, characterData: true});
}

export async function exerciseLiveTools(window, mode, {expectPage, typeMessage, pressKey}) {
  const contents = window.webContents;
  await expectPage(contents, 'the available omp harness', ({harness, ready}) => ready(harness) && /omp/i.test(harness.innerText));
  const scheme = process.argv.includes('--dark') ? 'dark' : 'light';
  await expectPage(contents, `the ${scheme} workspace theme`, (_, expected) => document.documentElement.dataset.theme === expected, scheme);
  await typeMessage(contents, mode === 'command' ? commandPrompt : filePrompt);
  await expectPage(contents, 'a ready Send action after the model catalog loads', ({button, main, ready}) => ready(button('Send', main)));
  const streams = mode === 'command'
    ? [['command', 'output', commandStart, commandStart + commandAppend]]
    : [
      ['write', 'input', writeStart, writeStart + writeAppend],
      ['edit', 'input', `+${editStart}`, `+${editStart}${editAppend}`],
      ['edit', 'output', diffStart, diffStart + editAppend],
    ];
  await contents.executeJavaScript(`(${trackMidLineReveals})(${JSON.stringify(streams)})`);
  pressKey(contents, 'Enter');
  const previewLine = (kind, part, expected) => expectPage(contents, `${kind} ${part} line: ${expected}`,
    ({transcript}, kind, part, expected) => {
      const lines = transcript?.querySelectorAll(`[data-preview-kind="${kind}"] .transcript-activity-preview-${part} > code`);
      return lines && Array.from(lines).some(line => line.textContent.trim() === expected);
    }, kind, part, expected);
  const clippedLine = (kind, part, fullLine, following) => expectPage(contents,
    `${kind} ${part} with an ellipsized line and visible rows below it`, ({transcript}, kind, part, fullLine, following) => {
      const region = transcript?.querySelector(`[data-preview-kind="${kind}"] .transcript-activity-preview-${part}`);
      const body = region?.closest('.transcript-activity-preview');
      if (!body || body.scrollHeight <= body.clientHeight || body.scrollWidth !== body.clientWidth ||
        transcript.scrollWidth !== transcript.clientWidth ||
        [...body.children].some(pane => pane.scrollHeight > pane.clientHeight + 1)) return false;
      const clipped = Array.from(region.children).find(line => line.textContent.trim() === fullLine);
      if (!clipped || clipped.scrollWidth <= clipped.clientWidth) return false;
      if (!getComputedStyle(clipped).fontFamily.startsWith('"JetBrains Mono"') ||
        !Array.from(document.fonts).some(face => face.family.includes('JetBrains Mono') && face.status === 'loaded')) return false;
      const {textOverflow, overflowX} = getComputedStyle(clipped);
      if (textOverflow !== 'ellipsis' || !['hidden', 'clip'].includes(overflowX)) return false;
      const viewport = body.getBoundingClientRect();
      const first = clipped.getBoundingClientRect();
      const lineHeight = parseFloat(getComputedStyle(clipped).lineHeight);
      if (viewport.height > 10 * lineHeight + 1) return false;
      const inView = (line, rect) => rect.height > 0 && rect.top >= viewport.top - 1 && rect.bottom <= viewport.bottom + 1 &&
        line.contains(document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2));
      if (!inView(clipped, first)) return false;
      let line = clipped;
      let bottom = first.bottom;
      for (const expected of following) {
        line = line.nextElementSibling;
        if (line?.textContent.trim() !== expected) return false;
        const rect = line.getBoundingClientRect();
        if (Math.abs(rect.height - first.height) > 1 || rect.top < bottom - 1 || !inView(line, rect)) return false;
        bottom = rect.bottom;
      }
      return true;
    }, kind, part, fullLine, following);
  if (mode === 'command') {
    const [[kind, part, start, end]] = streams;
    await previewLine(kind, part, start);
    const initial = await expectPage(contents, 'the running command duration', ({transcript}) =>
      transcript?.querySelector('[data-preview-kind="command"][data-status="running"] .transcript-activity-duration')?.textContent);
    await previewLine(kind, part, end);
    await expectPage(contents, 'elapsed time advancing with the command still running', ({transcript}, first) => {
      const row = transcript?.querySelector('[data-preview-kind="command"][data-status="running"]');
      const frame = row?.querySelector('.transcript-activity-detail');
      const clock = frame?.querySelector('footer .transcript-activity-duration');
      if (!clock || row.querySelector('button .transcript-activity-duration')) return false;
      const {top, bottom} = clock.getBoundingClientRect();
      const edge = frame.getBoundingClientRect().bottom;
      return top < edge && bottom > edge && clock.textContent !== first;
    }, initial);
    await previewLine(kind, part, 'Zone 09: 25 PSI · valve open');
    await previewLine(kind, part, 'Zone 18: 25 PSI · valve open');
    await clippedLine(kind, part, commandLong, commandTail);
  } else {
    const [[write, input, writeStart, writeEnd], [edit, , editStart, editEnd], [, output, diffStart, diffEnd]] = streams;
    await previewLine(write, input, writeStart);
    await previewLine(write, input, writeEnd);
    await previewLine(write, input, '- Inspect the valve and drip lines in zone 10');
    await previewLine(write, input, '- Inspect the valve and drip lines in zone 21');
    await clippedLine(write, input, writeLong, [writeTail]);
    await previewLine(edit, input, editStart);
    await previewLine(edit, input, editEnd);
    await previewLine(edit, input, `+${editSteps[9]}`);
    await previewLine(edit, input, `+${editSteps[20]}`);
    await clippedLine(edit, input, `+${editLong}`, [`+${editTail}`, patchEnd]);
    await previewLine(edit, output, diffStart);
    await expectPage(contents, 'red deletions and green additions with distinct line highlights', ({transcript}, removed, added) => {
      const edit = transcript?.querySelector('[data-preview-kind="edit"]');
      const lines = [...(edit?.querySelectorAll('code') ?? [])];
      return ['CUT 3.=3', removed, added].every(text => {
        const line = lines.find(node => text === added ? node.textContent.startsWith(added) : node.textContent === text);
        if (!line) return false;
        const paint = getComputedStyle(line);
        const [r, g, b] = (paint.color.match(/\d+/g) ?? []).map(Number);
        const [br, bg, bb] = (paint.backgroundColor.match(/[\d.]+/g) ?? []).map(Number);
        return text === added ? g > r && g > b && bg > br && bg > bb
          : r > g && r > b && br > bg && br > bb;
      });
    }, removedStep, diffStart);
    await previewLine(edit, output, diffEnd);
    await previewLine(edit, output, `+17 ${editSteps[13]}`);
    await clippedLine(edit, output, diffLong, [diffTail, diffContext]);
    await expectPage(contents, 'the previous write collapsed', ({transcript}) => !!transcript?.querySelector('[data-preview-kind="write"] [aria-expanded="false"]'));
  }
  await expectPage(contents, 'renderer-only tokens within the streamed lines', (_, streams) =>
    streams.every(([kind, part]) => window.liveToolSmokeReveals.has(`${kind}:${part}`)), streams);
  await expectPage(contents, 'the completed latest preview', ({transcript}, kind) => !!transcript?.querySelector(`[data-preview-kind="${kind}"][data-status="done"] [aria-expanded="true"]`), mode === 'command' ? 'command' : 'edit');
  if (mode === 'command') {
    await clippedLine('command', 'output', commandLong, commandTail);
    const finalTime = () => expectPage(contents, 'a single completed command with its final duration', ({transcript}) => {
      const rows = transcript?.querySelectorAll('[data-preview-kind="command"]');
      return rows?.length === 1 && rows[0].dataset.status === 'done' &&
        rows[0].querySelector('.transcript-activity-duration')?.textContent;
    });
    const final = await finalTime();
    await delay(1_200);
    assert.equal(await finalTime(), final);
  } else {
    await clippedLine('edit', 'output', diffLong, [diffTail, diffContext]);
    await delay(1_200);
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await serve();
