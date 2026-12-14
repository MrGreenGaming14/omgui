import assert from 'node:assert/strict';
import {createInterface} from 'node:readline';
import {setTimeout as delay} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';
import {checkpoint, release} from './smoke-checkpoint.mjs';

const commandPrompt = 'Check the orchard irrigation lines';
const filePrompt = 'Write the orchard checklist and add a pressure check';
const orchardPath = 'orchard.tsx';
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

const writeStart = 'export function';
const writeAppend = ' checkIrrigation(zone: string) {';
const writeStep = '  const status = "ready";';
const writeLong = `  logReadings("Baseline: ${readings}");`;
const writeTail = '  return <Checklist status={status} />; }';
const writeChunks = [writeStart, writeAppend,
  ...rowChunks([writeStep, ...zones.map(zone => `  inspectValve("zone ${zone}");`)], 4),
  `\n${writeLong}`, `\n${writeTail}`];

const editStart = '  const pressure =';
const editAppend = ' measurePressure("manifold");';
const editSteps = zones.map(zone => `  checkFlow("zone ${zone}");`);
const editLong = `  logReadings("Compare with baseline: ${readings}");`;
const editTail = '  savePressureReport(pressure);';
const patchEnd = '*** End Patch';
const editChunks = [`*** Begin Patch\n[${orchardPath}#A204]\nCUT 3.=3\nPUT >2:\n+${editStart}`, editAppend,
  ...rowChunks(editSteps.map(line => `+${line}`), 4),
  `\n+${editLong}`, `\n+${editTail}\n${patchEnd}`];
const diffStart = `+3 ${editStart}`;
const diffLong = `+${editSteps.length + 4} ${editLong}`;
const diffTail = `+${editSteps.length + 5} ${editTail}`;
const removedStep = '-3   const pressure = readPressure("manifold");';
const diffContext = `${editSteps.length + 6}   inspectValve("zone ${zones[1]}");`;
const diffChunks = [` 1 ${writeStart}${writeAppend}\n 2 ${writeStep}\n${removedStep}\n${diffStart}`, editAppend,
  ...rowChunks(editSteps.map((line, i) => `+${i + 4} ${line}`), 7),
  `\n${diffLong}`, `\n${diffTail}\n ${diffContext}`];

// Hold each partial line, its completion and the scrolled preview until inspected.
// Only visual demos need wall-clock pacing between the intervening rows.
const paced = process.env.OMGUI_SMOKE_PACED === '1';
async function stream(stage, chunks, send) {
  let snapshot = '';
  for (const [index, chunk] of chunks.entries()) {
    snapshot += chunk;
    send(snapshot, chunk);
    if (paced) await delay(850);
    if (index === 0) await checkpoint(`${stage}-start`);
    if (index === 1) await checkpoint(`${stage}-line`);
  }
  await checkpoint(`${stage}-tail`);
  return snapshot;
}

// Replay omp RPC frames at the process boundary. The adapter, journal, IPC,
// transcript polling and renderer all run as they do in the desktop app.
async function serve() {
  if (!process.argv.includes('rpc-ui') && !process.argv.includes('rpc')) { console.log('omp 19.0.0'); return; }
  const model = {provider: 'fixture', id: 'orchard', name: 'Orchard tools'};
  const emit = frame => console.log(JSON.stringify(frame));
  const text = value => ({content: [{type: 'text', text: value}]});
  const tool = (type, toolName, fields) => emit({type, toolName, toolCallId: toolName, ...fields});
  const update = event => emit({type: 'message_update', message: {role: 'assistant'}, assistantMessageEvent: {contentIndex: 0, ...event}});
  async function file(name, chunks, renderedDiff) {
    const block = {type: 'toolCall', id: name, name, arguments: {}};
    update({type: 'toolcall_start', block});
    const isWrite = name === 'write';
    let prefix = isWrite ? `{"path":${JSON.stringify(orchardPath)},"content":"` : '{"input":"';
    const input = await stream(name, chunks, (_, chunk) => {
      update({type: 'toolcall_delta', delta: prefix + JSON.stringify(chunk).slice(1, -1)});
      prefix = '';
    });
    update({type: 'toolcall_delta', delta: '"}'});
    const args = isWrite ? {path: orchardPath, content: input} : {input};
    const result = text(`Updated ${orchardPath}`);
    if (renderedDiff) {
      const diff = await stream('diff', renderedDiff, diff => tool('tool_stream_update', name, {
        update: {streaming: true, files: [{path: orchardPath, diff}]},
      }));
      result.details = {diff};
    }
    update({type: 'toolcall_end', toolCall: {...block, arguments: args}});
    tool('tool_execution_start', name, {args});
    if (paced) await delay(600);
    tool('tool_execution_end', name, {result});
  }
  emit({type: 'ready', protocolVersion: 1, supportedProtocolVersions: [1, 2], maxFrameBytes: 1048576});
  for await (const line of createInterface({input: process.stdin, crlfDelay: Infinity})) {
    const {id, type, message} = JSON.parse(line);
    const answer = data => emit({type: 'response', id, command: type, success: true, data});
    if (type === 'negotiate_protocol') answer({protocolVersion: 2});
    else if (type === 'get_available_models') answer({models: [model]});
    else if (type === 'get_state') answer({sessionId: 'orchard-tools', model, isStreaming: false});
    else if (type === 'prompt' && message !== '/rename') {
      answer({agentInvoked: true});
      emit({type: 'agent_start'});
      emit({type: 'message_start', message: {role: 'user', content: message}});
      if (message === commandPrompt) {
        tool('tool_execution_start', 'bash', {args: {command: './check-irrigation --beds east,west'}});
        if (paced) await delay(450);
        const output = await stream('command', commandChunks, snapshot =>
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

export async function exerciseLiveTools(window, mode, {expectPage, mouseClick, typeMessage, pressKey, screenshot}) {
  const contents = window.webContents;
  await expectPage(contents, 'the available omp harness', ({harness, ready}) => ready(harness) && /omp/i.test(harness.innerText));
  const scheme = process.argv.includes('--dark') ? 'dark' : 'light';
  await expectPage(contents, `the ${scheme} workspace theme`, (_, expected) => document.documentElement.dataset.theme === expected, scheme);
  mouseClick(contents, await expectPage(contents, 'the OMP model picker', ({point, sessionPicker}) => point(sessionPicker('Model'))));
  mouseClick(contents, await expectPage(contents, 'the offline tools model', ({point, visible}) =>
    point([...document.querySelectorAll('[role="option"]')].find(option => visible(option) && option.innerText.includes('Orchard tools')))));
  mouseClick(contents, await expectPage(contents, 'the composer after choosing the model', ({composer, point}) => point(composer)));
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
  const previewLine = (kind, part, expected, tokens) => expectPage(contents, `${kind} ${part} line: ${expected}`,
    ({transcript}, kind, part, expected, tokens) => {
      const pane = transcript?.querySelector(`[data-preview-kind="${kind}"] .transcript-activity-preview-${part}`);
      const line = [...(pane?.children ?? [])].find(line => line.textContent.trim() === expected.trim());
      if (!line || !tokens) return !!line;
      const painted = [...line.querySelectorAll('[class^="astryx-token-"]')];
      if (!tokens.length) return painted.length === 0;
      const matches = tokens.map(([type, text]) => painted.find(token =>
        token.classList.contains(`astryx-token-${type}`) && token.textContent === text));
      return matches.every(Boolean) && new Set(matches.map(token => getComputedStyle(token).color)).size > 1;
    }, kind, part, expected, tokens ?? null);
  const fileHeader = (kind, added, removed = 0) => expectPage(contents,
    `${kind} file header for ${orchardPath} with +${added} and ${removed ? `-${removed}` : 'no deletions'}`,
    ({transcript}, kind, path, added, removed) => {
      const header = transcript?.querySelector(`[data-preview-kind="${kind}"] .transcript-file-header`);
      const target = header?.querySelector('samp');
      const additions = header?.querySelector('[data-count=added]');
      const deletions = header?.querySelector('[data-count=removed]');
      return target?.textContent === path && target.title === path &&
        additions?.textContent.trim() === `+${added}` &&
        (removed ? deletions?.textContent.trim() === `-${removed}` : deletions === null);
    }, kind, orchardPath, added, removed);
  const clippedLine = (kind, part, fullLine, following) => expectPage(contents,
    `${kind} ${part} with an ellipsized line and full-width visible rows below it`, ({transcript}, kind, part, fullLine, following, scheme) => {
      const region = transcript?.querySelector(`[data-preview-kind="${kind}"] .transcript-activity-preview-${part}`);
      const body = region?.closest('.transcript-activity-preview');
      const frame = body?.closest('.transcript-activity-detail');
      if (!frame || body.scrollHeight <= body.clientHeight || body.scrollWidth !== body.clientWidth ||
        transcript.scrollWidth !== transcript.clientWidth ||
        [...body.children].some(pane => pane.scrollHeight > pane.clientHeight + 1)) return false;
      const clipped = Array.from(region.children).find(line => line.textContent.trim() === fullLine.trim());
      if (!clipped || clipped.scrollWidth <= clipped.clientWidth) return false;
      if (!getComputedStyle(clipped).fontFamily.startsWith('"JetBrains Mono"') ||
        !Array.from(document.fonts).some(face => face.family.includes('JetBrains Mono') && face.status === 'loaded')) return false;
      const {textOverflow, overflowX} = getComputedStyle(clipped);
      if (textOverflow !== 'ellipsis' || !['hidden', 'clip'].includes(overflowX)) return false;
      const viewport = body.getBoundingClientRect();
      const first = clipped.getBoundingClientRect();
      const inner = frame.getBoundingClientRect();
      const style = getComputedStyle(frame);
      const corners = [style.borderTopLeftRadius, style.borderTopRightRadius, style.borderBottomRightRadius, style.borderBottomLeftRadius];
      const borders = [style.borderTopWidth, style.borderRightWidth, style.borderBottomWidth, style.borderLeftWidth];
      if (!corners.every(radius => parseFloat(radius) > 0) || !borders.every(width => parseFloat(width) === 0)) return false;
      if (scheme === 'dark') {
        const canvas = document.createElement('canvas').getContext('2d');
        const measure = fill => {
          canvas.clearRect(0, 0, 1, 1);
          canvas.fillStyle = fill;
          canvas.fillRect(0, 0, 1, 1);
          const [r, g, b, alpha] = canvas.getImageData(0, 0, 1, 1).data;
          return {light: r * .2126 + g * .7152 + b * .0722, alpha};
        };
        let backdrop;
        for (let node = transcript; node; node = node.parentElement) {
          const candidate = measure(getComputedStyle(node).backgroundColor);
          if (candidate.alpha === 255) { backdrop = candidate; break; }
        }
        const fill = measure(style.backgroundColor);
        if (!backdrop || fill.alpha !== 255 || fill.light <= backdrop.light) return false;
      }
      const reachesEdges = rect => Math.abs(rect.left - inner.left) <= 1 &&
        Math.abs(rect.right - inner.right) <= 1;
      if (!reachesEdges(first)) return false;
      const lineHeight = parseFloat(getComputedStyle(clipped).lineHeight);
      if (viewport.height > 10 * lineHeight + 1) return false;
      const inView = (line, rect) => {
        const y = rect.top + rect.height / 2;
        return rect.height > 0 && rect.top >= viewport.top - 1 && rect.bottom <= viewport.bottom + 1 &&
          line.contains(document.elementFromPoint(rect.left + rect.width / 2, y)) &&
          line.contains(document.elementFromPoint(inner.right - 1, y));
      };
      if (!inView(clipped, first)) return false;
      let line = clipped;
      let bottom = first.bottom;
      for (const expected of following) {
        line = line.nextElementSibling;
        if (line?.textContent.trim() !== expected.trim()) return false;
        const rect = line.getBoundingClientRect();
        if (!reachesEdges(rect) || Math.abs(rect.height - first.height) > 1 || rect.top < bottom - 1 || !inView(line, rect)) return false;
        bottom = rect.bottom;
      }
      return true;
    }, kind, part, fullLine, following, scheme);
  if (mode === 'command') {
    const [[kind, part, start, end]] = streams;
    await previewLine(kind, 'input', './check-irrigation --beds east,west', []);
    await previewLine(kind, part, start, []);
    const initial = await expectPage(contents, 'the running command duration', ({transcript}) =>
      transcript?.querySelector('[data-preview-kind="command"][data-status="running"] .transcript-activity-duration')?.textContent);
    await release('command-start');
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
    await release('command-line');
    await previewLine(kind, part, 'Zone 09: 25 PSI · valve open');
    await previewLine(kind, part, 'Zone 18: 25 PSI · valve open');
    await clippedLine(kind, part, commandLong, commandTail);
    await screenshot(contents, 'command');
    await release('command-tail');
  } else {
    const [[write, input, writeStart, writeEnd], [edit, , editStart, editEnd], [, output, diffStart, diffEnd]] = streams;
    await previewLine(write, input, writeStart);
    await fileHeader(write, 1);
    await release('write-start');
    await previewLine(write, input, writeEnd, [['keyword', 'export'], ['function', 'checkIrrigation']]);
    await release('write-line');
    await previewLine(write, input, 'inspectValve("zone 10");', [['function', 'inspectValve'], ['string', '"zone 10"']]);
    await previewLine(write, input, 'inspectValve("zone 21");');
    await clippedLine(write, input, writeLong, [writeTail]);
    await previewLine(write, input, writeTail, [['keyword', 'return'], ['type', 'Checklist'], ['operator', '<']]);
    await fileHeader(write, zones.length + 4);
    await screenshot(contents, 'write');
    await release('write-tail');
    await previewLine(edit, input, editStart);
    await fileHeader(edit, 1, 1);
    await previewLine(edit, input, `[${orchardPath}#A204]`, []);
    await previewLine(edit, input, 'PUT >2:', []);
    await previewLine(edit, input, 'CUT 3.=3', []);
    await release('edit-start');
    await previewLine(edit, input, editEnd, [['keyword', 'const'], ['function', 'measurePressure'], ['string', '"manifold"']]);
    await release('edit-line');
    await previewLine(edit, input, `+${editSteps[9]}`);
    await previewLine(edit, input, `+${editSteps[20]}`);
    await clippedLine(edit, input, `+${editLong}`, [`+${editTail}`, patchEnd]);
    await fileHeader(edit, editSteps.length + 3, 1);
    await release('edit-tail');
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
    await release('diff-start');
    await previewLine(edit, output, diffEnd, [['keyword', 'const'], ['function', 'Pressure'], ['string', '"manifold"']]);
    await expectPage(contents, 'only the changed parts of the two replacement lines have stronger diff paint', ({transcript}, removed, added) => {
      const lines = [...(transcript?.querySelectorAll('[data-preview-kind="edit"] .transcript-activity-preview-output > code') ?? [])];
      return [[removed, 'read'], [added, 'measure']].every(([text, expected]) => {
        const line = lines.find(node => node.textContent === text);
        const changes = [...(line?.querySelectorAll('[data-diff-fragment]') ?? [])];
        return changes.map(fragment => fragment.textContent).join('') === expected &&
          changes.every(fragment => getComputedStyle(fragment).backgroundColor !== 'rgba(0, 0, 0, 0)');
      });
    }, removedStep, diffEnd);
    await release('diff-line');
    await previewLine(edit, output, `+17 ${editSteps[13]}`);
    await clippedLine(edit, output, diffLong, [diffTail, diffContext]);
    await expectPage(contents, 'the previous write collapsed', ({transcript}) => !!transcript?.querySelector('[data-preview-kind="write"] [aria-expanded="false"]'));
    await screenshot(contents, 'diff');
    await release('diff-tail');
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
    await fileHeader('edit', editSteps.length + 3, 1);
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await serve();
