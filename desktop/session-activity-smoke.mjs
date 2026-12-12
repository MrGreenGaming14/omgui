import assert from 'node:assert/strict';
import {access, appendFile, readFile, writeFile} from 'node:fs/promises';
import {release} from 'node:os';
import {join} from 'node:path';
import {createInterface} from 'node:readline';
import {setTimeout as delay} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';

const project = 'Orchard Study';
const activity = 'session-activity';
const title = 'Review the orchard stations';
const followUp = 'Check the plot ledger and both stations';
const reply = 'The orchard station review is ready for sign-off.';
const summary = 'The east and west stations were reviewed.';
const comparisons = [
  {title: 'Review the meadow stations', input: 200, output: 23},
  {title: 'Review the greenhouse stations', input: 300, output: 29},
];
const scaleTitle = 'Orchard survey performance fixture';
const turnCount = 100;
const sampleCount = 30;
const contextWindow = 800;
const contextStart = 100;
const rawMarker = 'fixture-raw-tool-payload';
const root = () => process.env.OMGUI_SMOKE_ROOT;
const workspace = () => join(root(), 'orchard');
const sampleContext = sample => ({used: sample === 1 ? 0 : contextStart + sample, window: sample === 1 ? 640 : contextWindow});
const launches = () => join(root(), 'activity-rpc-launches');
const checkpoint = () => join(root(), 'session-activity-checkpoint.json');
const releaseSample = sample => writeFile(join(root(), `activity-release-${sample}`), '');

export async function prepareSessionActivity(native, data, smokeRoot) {
  await writeFile(join(data, 'config.toml'),
    'version = 1\n[harness]\ndefault = "omp"\n[network.discovery]\nmdns = false\ntailscale = false\n');
  await native.createProject(data, project, join(smokeRoot, 'orchard'), '');
}

async function gate(sample) {
  const path = join(root(), `activity-release-${sample}`);
  const deadline = performance.now() + 12_000;
  while (true) {
    try {
      await access(path);
      return;
    } catch (error) {
      if (error.code !== 'ENOENT') throw error;
    }
    assert.ok(performance.now() < deadline, `Smoke did not release activity sample ${sample}`);
    await delay(4);
  }
}

// Fake only the harness endpoint. Production OMP mapping, local journals,
// session-change feed, native projection, IPC and renderer handle these frames.
async function serve() {
  if (!process.argv.includes('rpc-ui')) { console.log('omp 19.0.0'); return; }
  assert.equal(process.cwd(), workspace());
  await appendFile(launches(), `${process.pid}\n`);
  const emit = frame => console.log(JSON.stringify(frame));
  const model = {provider: 'fixture', id: 'orchard-model', name: 'Orchard model'};
  const start = (toolCallId, toolName, intent, args) => emit({type: 'tool_execution_start', toolCallId, toolName, intent, args});
  const end = (toolCallId, fields) => emit({type: 'tool_execution_end', toolCallId, ...fields});
  const lifecycle = (id, parentToolCallId, description, status, index = 0) => emit({
    type: 'subagent_lifecycle', payload: {id, parentToolCallId, agent: 'survey-worker', description, status, index},
  });
  const progress = (id, parentToolCallId, contextTokens, window = contextWindow) => emit({
    type: 'subagent_progress', payload: {parentToolCallId, progress: {id, contextTokens, contextWindow: window}},
  });
  let count = 0;
  function assistant(text, input, output) {
    const messageId = `activity-model-${count}`;
    const message = {role: 'assistant', model: model.id, provider: model.provider};
    const update = event => emit({type: 'message_update', messageId, message, assistantMessageEvent: {contentIndex: 0, ...event}});
    emit({type: 'message_start', messageId, message});
    update({type: 'text_start'});
    update({type: 'text_delta', delta: text});
    update({type: 'text_end', content: text});
    emit({type: 'message_end', messageId, message: {...message, content: [{type: 'text', text}],
      usage: {input, output, totalTokens: input + output, cacheRead: 0, cacheWrite: 0}}});
  }
  function finish(id) {
    emit({type: 'prompt_result', id, status: 'completed', agentInvoked: true});
    emit({type: 'session_settled'});
  }
  let waiting;
  emit({type: 'ready', protocolVersion: 1, supportedProtocolVersions: [1, 2], maxFrameBytes: 1048576});
  for await (const line of createInterface({input: process.stdin, crlfDelay: Infinity})) {
    const frame = JSON.parse(line);
    const {type, id, message} = frame;
    const answer = data => emit({type: 'response', id, command: type, success: true, data});
    if (type === 'negotiate_protocol') answer({protocolVersion: 2});
    else if (type === 'get_state') answer({sessionId: `activity-fixture-${process.pid}`, model, isStreaming: false});
    else if (type === 'get_available_models') answer({models: [model]});
    else if (type === 'prompt' && message !== '/rename') {
      count++;
      answer({agentInvoked: true});
      emit({type: 'agent_start'});
      emit({type: 'message_start', message: {role: 'user', content: message}});
      if (message === title) {
        // Stagger actual RPC events so the adapter records overlapping intervals.
        start('inventory', 'find', 'Locate the station files');
        await delay(150);
        start('manifest', 'read', 'Check the manifest');
        await delay(320);
        end('inventory');
        await delay(210);
        end('manifest');
        assistant(reply, 101, 17);
        finish(id);
      } else if (message === followUp) {
        await delay(90);
        assistant('I will check both stations in parallel.', 124, 18);
        start('survey', 'task', 'Survey both stations');
        await delay(80);
        lifecycle('east', 'survey', 'Check the east station', 'started');
        progress('east', 'survey', 42);
        await delay(110);
        lifecycle('west', 'survey', 'Check the west station', 'started', 1);
        await delay(60);
        start('index', 'grep', 'Check the station index', {query: rawMarker});
        await delay(380);
        end('index', {isError: true, result: {content: [{type: 'text', text: `No matching station: ${rawMarker}`}]}});
        await delay(90);
        start('ledger', 'read', 'Review the plot ledger', {path: 'plot-ledger.txt'});
        await delay(70);
        waiting = id;
        emit({type: 'extension_ui_request', id: 'plot-ledger-review', method: 'select',
          title: 'Allow tool: read', options: ['Approve Once', 'Deny']});
      } else if (message === scaleTitle || message.startsWith(`${scaleTitle}: `)) {
        const last = count === turnCount;
        assistant('Survey records checked.', 4, 2);
        // Each finished turn has a turn, a model message (no recorded times),
        // and 98 calls. The last replaces two calls with a task and linked job.
        for (let row = 0; row < (last ? 96 : 98); row++) {
          const call = `survey-${row}`;
          start(call, 'read', `Review plot ${row + 1}`);
          end(call);
        }
        if (last) {
          start('scale-task', 'task', 'Survey the last station');
          lifecycle('scale-worker', 'scale-task', 'Monitor the last station', 'started');
          progress('scale-worker', 'scale-task', contextStart);
          // Keep the same job running. Each release changes only recorded job
          // metadata; the last two are probes while Activity is hidden/closed.
          for (let sample = 1; sample <= sampleCount + 2; sample++) {
            await gate(sample);
            const {used, window} = sampleContext(sample);
            progress('scale-worker', 'scale-task', used, window);
          }
          lifecycle('scale-worker', 'scale-task', 'Monitor the last station', 'completed');
          end('scale-task');
        }
        finish(id);
      } else {
        const reference = comparisons.find(reference => reference.title === message);
        assert.ok(reference, `Unexpected fixture prompt: ${message}`);
        assistant('The reference survey is complete.', reference.input, reference.output);
        await delay(reference === comparisons[0] ? 720 : 960);
        finish(id);
      }
    } else if (type === 'extension_ui_response') {
      assert.equal(id, 'plot-ledger-review');
      assert.equal(frame.value, 'Approve Once');
      assert.ok(waiting);
      end('ledger');
      lifecycle('east', 'survey', 'Check the east station', 'completed');
      lifecycle('west', 'survey', 'Check the west station', 'failed', 1);
      end('survey');
      finish(waiting);
      waiting = undefined;
      emit({type: 'manual_compaction_start', mode: 'handoff'});
      emit({type: 'manual_compaction_end', result: {summary, tokensBefore: 260}});
    } else answer(type === 'prompt' ? {agentInvoked: false} : {});
  }
}

// Serialized by evaluate/expectPage, so this helper has no captured variables.
function observe(page, action, id, value) {
  const panel = document.querySelector('[data-session-activity]');
  const viewport = panel?.querySelector('[data-activity-timeline]');
  const row = viewport?.querySelector(`[data-activity-row="${id}"]`);
  if (action === 'closed') return !page.tabFor('session-activity') && !page.visible(panel);
  if (action === 'hidden') return !page.visible(panel);
  if (!page.visible(panel)) return false;
  if (action === 'point') return page.point(row);
  if (action === 'selected') return row?.getAttribute('aria-selected') === 'true';
  if (action === 'focus') return document.activeElement === viewport;
  if (action === 'context') {
    const context = panel.querySelector(`[data-activity-context][data-used="${id}"][data-window="${value}"]`);
    const format = new Intl.NumberFormat();
    return page.visible(context) && context.innerText.includes(`${format.format(id)} / ${format.format(value)} tokens`);
  }
  return page.visible(row);
}

// Observe Chromium frames without changing renderer state. Require the row or
// context reading to be on-screen, then allow a paint before returning.
function paintedActivity(_page, id, used, window, title) {
  const start = performance.now();
  let peak = 0;
  const format = new Intl.NumberFormat();
  const reading = used === null ? null : `${format.format(used)} / ${format.format(window)} tokens`;
  let painted = false;
  return new Promise(resolve => {
    function frame(now) {
      const panel = document.querySelector('[data-session-activity]');
      peak = Math.max(peak, panel?.querySelectorAll('[data-activity-row]').length ?? 0);
      const target = panel?.querySelector(used === null ? `[data-activity-row="${id}"]`
        : `[data-activity-context][data-used="${used}"][data-window="${window}"]`);
      const rect = target?.getBoundingClientRect();
      const viewport = (used === null ? target?.closest('[data-activity-timeline]') : panel)?.getBoundingClientRect();
      const visible = rect?.width > 0 && rect?.height > 0 && rect.top < Math.min(innerHeight, viewport?.bottom) &&
        rect.bottom > Math.max(0, viewport?.top) && rect.left < innerWidth && rect.right > 0 &&
        getComputedStyle(target).visibility === 'visible' && !target.closest('[aria-hidden="true"], [inert]') &&
        (!title || panel.innerText.includes(title)) && (!reading || target.innerText.includes(reading));
      if (painted && visible) resolve({peak, painted: true});
      else if (now - start >= 4_000) resolve({peak, painted: false});
      else {
        painted = visible;
        requestAnimationFrame(frame);
      }
    }
    requestAnimationFrame(frame);
  });
}

export async function exerciseSessionActivity(window, native, data, ui, requests, reopened) {
  const {chooseByKeyboard, clickButton, clickTab, evaluate, expectPage, mouseClick, pressKey, screenshot, waitFor} = ui;
  const contents = window.webContents;
  window.setContentSize(1440, 960);
  const timeline = async (id, revision = null) => JSON.parse(await native.sessionTimeline(data, id, revision));
  const openActivity = async pane => {
    await clickButton(contents, 'Add tile', {pane});
    await clickButton(contents, 'Session Activity', 'menu');
  };
  const sessionPoint = async name => {
    const expanded = await expectPage(contents, `the ${project} project`, ({button, nav}, name) =>
      button(name, nav)?.getAttribute('aria-expanded'), project);
    if (expanded === 'false') await chooseByKeyboard(contents, project, 'nav');
    await expectPage(contents, `the expanded ${project} project`, ({button, nav}, name) =>
      button(name, nav)?.getAttribute('aria-expanded') === 'true', project);
    return expectPage(contents, `a clickable ${name} session`, ({button, nav, point}, name) =>
      point(button(name, nav)), name);
  };
  const selectSession = async name => {
    mouseClick(contents, await sessionPoint(name));
    await expectPage(contents, `the selected ${name} session`, ({button, nav}, name) =>
      button(name, nav)?.getAttribute('aria-current') === 'true', name);
  };
  const expectRow = row => expectPage(contents, `a visible Activity ${row.kind} row`, observe, 'row', row.id);
  const selectRow = async row => {
    mouseClick(contents, await expectPage(contents, `a clickable Activity ${row.kind} row`, observe, 'point', row.id));
    await expectPage(contents, `selected Activity ${row.kind} details`, observe, 'selected', row.id);
  };
  const focusTimeline = async () => {
    const stops = await evaluate(contents, ({visible}) => [...document.querySelectorAll(
      'button, a[href], input, select, textarea, [tabindex]')].filter(node => node.tabIndex >= 0 && visible(node)).length + 2);
    for (let step = 0; step < stops; step++) {
      if (await evaluate(contents, observe, 'focus')) return;
      pressKey(contents, 'Tab');
      await evaluate(contents, () => new Promise(resolve => requestAnimationFrame(resolve)));
    }
    assert.fail('Could not reach the Activity timeline with Tab');
  };
  const jump = async (row, text) => {
    assert.match(row.chat, /^[1-9]\d*$/, 'A recorded source has a canonical Chat anchor');
    await clickButton(contents, 'Show in Chat', {pane: activity});
    await expectPage(contents, `Chat revealing and focusing ${row.kind} ${row.chat}`, ({transcript, visible}, id, text) => {
      const anchor = transcript?.querySelector(`[data-activity-chat-anchor="${id}"]`);
      if (!visible(anchor) || document.activeElement !== anchor) return false;
      const bounds = transcript.getBoundingClientRect();
      const rect = anchor.getBoundingClientRect();
      return rect.bottom > bounds.top && rect.top < bounds.bottom && (!text || anchor.innerText.includes(text));
    }, row.chat, text ?? null);
  };
  const snapshot = async phase => {
    if (!process.env.OMGUI_SCREENSHOT) return;
    await evaluate(contents, () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    const text = await evaluate(contents, () => document.body.innerText);
    assert.ok(!text.includes(root()) && !text.includes(rawMarker), 'Only synthetic display labels, not filesystem paths or tool payloads, belong in release images');
    await screenshot(contents, `session-activity-${phase}`);
  };

  if (reopened) {
    const saved = JSON.parse(await readFile(checkpoint(), 'utf8'));
    const actual = await timeline(saved.id);
    assert.equal(actual.live, false, 'Reading the persisted timeline must not resume the harness');
    assert.deepEqual(actual.rows, saved.rows, 'Canonical IDs, links, statuses and metrics must survive an Electron restart');
    await selectSession(title);
    await clickTab(contents, activity);
    const compact = actual.rows.find(row => row.kind === 'compaction');
    await selectRow(compact);
    await snapshot('reopened');
    await jump(compact);
    assert.equal(await readFile(launches(), 'utf8'), saved.launches, 'Opening Activity and Chat from disk must not start OMP');
    console.log('Desktop Session Activity reopened: retained canonical activity and Chat anchors without reconnecting');
    return;
  }

  const start = () => native.startSession(data, 'omp', workspace(), undefined, project);
  const send = async (id, prompt) => assert.equal((await native.send(data, id, prompt)).state, 'accepted');
  const settled = (id, previous, revision, description) => waitFor(async () => {
    const read = await timeline(id, revision);
    const turn = read.rows.findLast(row => row.kind === 'turn');
    return turn && turn.id !== previous && turn.status === 'done' && {turn: turn.id, revision: read.revision};
  }, () => `OMP did not settle ${description}`);
  for (const reference of comparisons) {
    const id = await start();
    await send(id, reference.title);
    await settled(id, null, null, reference.title);
  }
  const id = await start();
  await send(id, title);
  const firstTurn = await settled(id, null, null, title);
  await send(id, followUp);
  const live = await waitFor(async () => {
    const read = await timeline(id);
    return read.rows.some(row => row.kind === 'decision' && row.status === 'waiting') && read;
  }, () => 'The fake harness approval did not reach the canonical timeline');
  assert.equal(live.live, true);
  assert.equal(live.harness, 'omp');
  const turn = live.rows.findLast(row => row.kind === 'turn');
  const assistant = live.rows.find(row => row.kind === 'model');
  const parent = live.rows.find(row => row.kind === 'call' && row.label === 'task');
  const failed = live.rows.find(row => row.kind === 'call' && row.status === 'error');
  const decision = live.rows.find(row => row.kind === 'decision');
  const jobs = live.rows.filter(row => row.kind === 'job' && row.parent === parent?.id);
  assert.ok(turn && assistant && parent && failed && decision);
  assert.equal(jobs.length, 2, 'Both worker starts must be nested under the one explicitly linked task call');
  assert.ok(jobs.every(job => job.turn === turn.id && job.status === 'running' && job.ended === undefined), 'Both linked workers are live concurrently');
  assert.ok(Number.isSafeInteger(parent.started) && parent.ended === undefined &&
    parent.started <= failed.started && failed.started <= failed.ended, 'The failed call ran while the task was still open');
  assert.equal(live.rows.find(row => row.id === decision.parent)?.kind, 'call', 'The pending approval is linked to its call');
  assert.ok(!JSON.stringify(live).includes(rawMarker), 'Activity IPC must not project raw tool arguments or output');
  assert.equal(JSON.parse(await native.listSessions(data)).find(row => row.id === id)?.title, title);

  await selectSession(title);
  await openActivity('chat');
  await expectRow(turn);
  await expectPage(contents, 'overlapping measured intervals and no fabricated span for untimed or open work',
    (_, model, task, first, second) => {
      const mark = id => document.querySelector(`[data-activity-row="${id}"] [data-mark]`);
      const a = mark(first)?.getBoundingClientRect();
      const b = mark(second)?.getBoundingClientRect();
      return !mark(model) && mark(task)?.dataset.mark === 'start' && a && b && a.left < b.left &&
        b.left < a.right && a.right < b.right;
    }, assistant.id, parent.id, ...live.rows.filter(row => row.turn === firstTurn.turn && row.kind === 'call').map(row => row.id));
  await expectPage(contents, 'explicitly nested workers one level below their task call', (_, parent, jobs) => {
    const row = id => document.querySelector(`[data-activity-row="${id}"]`);
    const level = Number(row(parent)?.getAttribute('aria-level'));
    return level === 2 && jobs.every(id => Number(row(id)?.getAttribute('aria-level')) === level + 1);
  }, parent.id, jobs.map(job => job.id));
  await focusTimeline();
  pressKey(contents, 'Home');
  pressKey(contents, 'Down');
  pressKey(contents, 'Down');
  pressKey(contents, 'Down');
  pressKey(contents, 'Enter');
  await expectPage(contents, 'arrow keys then Enter select the recorded model row', observe, 'selected', assistant.id);
  await jump(assistant, reply);
  await clickTab(contents, activity);
  await clickButton(contents, '1 failed', {pane: activity});
  await expectPage(contents, 'failure shortcut selects the failed call', observe, 'selected', failed.id);
  await expectPage(contents, 'the selected call shows the recorded failure', ({visible}) => {
    const details = document.querySelector('[data-activity-details]');
    return visible(details) && /\b(failed|error)\b/i.test(details.innerText);
  });
  await expectPage(contents, 'live job context in the Activity tile', observe, 'context', 42, contextWindow);
  await snapshot('live');
  // Below the workbench breakpoint the app switches to Chat-only mode.
  window.setContentSize(840, 900);
  await expectPage(contents, 'the Activity tile fits a narrow workspace pane', ({visible}) => {
    const panel = document.querySelector('[data-session-activity]');
    return innerWidth === 840 && visible(panel) && panel.clientWidth < 672 && panel.scrollWidth <= panel.clientWidth + 1 &&
      visible(panel.querySelector('[data-activity-timeline]'));
  });
  await clickButton(contents, '1 pending', {pane: activity});
  await expectPage(contents, 'pending shortcut selects the approval', observe, 'selected', decision.id);
  await snapshot('narrow');
  window.setContentSize(1440, 960);
  await expectPage(contents, 'the restored workbench width', () => innerWidth === 1440);
  await clickButton(contents, 'Open pending decisions', {pane: activity});
  const decisionTarget = ({point, button, visible}, label) => {
    const panel = document.querySelector('[aria-label="Pending decisions"]');
    const target = button(label, panel);
    return visible(panel) && point(target);
  };
  mouseClick(contents, await expectPage(contents, 'the original pending approval in Decisions', decisionTarget, 'Allow once'));
  const completed = await waitFor(async () => {
    const read = await timeline(id);
    return read.rows.some(row => row.kind === 'compaction' && row.status === 'done') && read;
  }, () => 'The approved OMP turn and compaction did not finish in the journal');
  assert.equal(completed.rows.find(row => row.id === turn.id)?.status, 'done');
  assert.equal(completed.rows.find(row => row.id === decision.id)?.status, 'answered');
  const compaction = completed.rows.find(row => row.kind === 'compaction');
  assert.equal(compaction.turn, undefined);
  assert.deepEqual(compaction.covers, [firstTurn.turn, turn.id]);
  assert.deepEqual(completed.rows.filter(row => jobs.some(job => job.id === row.id)).map(row => row.status).sort(), ['done', 'error']);
  await clickTab(contents, activity);
  await compareSessions(contents, ui, snapshot);
  await exerciseScale(contents, ui, requests, {start, send, settled, timeline, sessionPoint, focusTimeline});
  await selectSession(title);
  await openActivity('chat');
  await expectRow(turn);
  await writeFile(checkpoint(), JSON.stringify({id, rows: (await timeline(id)).rows, launches: await readFile(launches(), 'utf8')}));
}

async function compareSessions(contents, {clickButton, expectPage, mouseClick}, snapshot) {
  const choose = async (label, title) => {
    mouseClick(contents, await expectPage(contents, `the ${label} comparison selector`, ({point, ready}, label) => {
      const panel = document.querySelector('[data-session-activity]');
      const selector = [...(panel?.querySelectorAll('[role="combobox"]') ?? [])].find(node => {
        const labelledBy = node.getAttribute('aria-labelledby')?.split(/\s+/).map(id => document.getElementById(id)?.textContent) ?? [];
        labelledBy.push(...Array.from(node.labels ?? [], label => label.textContent));
        return ready(node) && (node.getAttribute('aria-label') === label || labelledBy.some(value => value?.trim() === label));
      });
      return point(selector);
    }, label));
    mouseClick(contents, await expectPage(contents, `the local session ${title} in ${label}`, ({point, visible}, title) =>
      point([...document.querySelectorAll('[role="option"]')].find(option => visible(option) && option.innerText.trim().startsWith(title))), title));
  };
  const metrics = (baseline, ...sessions) => expectPage(contents, `recorded metrics and ${sessions.length} session routes`,
    ({visible, button}, sessions, baseline) => {
      const panel = document.querySelector('[aria-label="Session comparison"]');
      const selector = '[data-activity-comparison-session]';
      const tokensFor = slot => panel.querySelector(`[data-metric="tokens"] [data-slot="${slot}"]`);
      return visible(panel) && [...panel.querySelectorAll(selector)].filter(visible).length === sessions.length &&
        sessions.every(({title, tokens}) => {
          const section = button(`Open timeline for ${title}`, panel)?.closest(selector);
          const cell = section && tokensFor(section.dataset.activityComparisonSession);
          return cell && (title === baseline) === (section.dataset.baseline === 'true') &&
            panel.querySelector('[data-metric="wallMs"]') && Number.parseInt(cell.innerText, 10) === tokens &&
            (title === baseline || cell.innerText.includes('%'));
        });
    }, sessions, baseline);
  const current = {title, tokens: 260};
  const [second, third] = comparisons.map(({title, input, output}) => ({title, tokens: input + output}));
  await clickButton(contents, 'Compare sessions', {pane: activity});
  await choose('Session 2', second.title);
  await choose('Baseline', `Session 2: ${second.title}`);
  await metrics(second.title, current, second);
  await choose('Session 3', third.title);
  await metrics(second.title, current, second, third);
  await choose('Baseline', `Session 3: ${third.title}`);
  await metrics(third.title, current, second, third);
  await snapshot('comparison');
  await clickButton(contents, `Open timeline for ${third.title}`, {pane: activity});
  await expectPage(contents, 'comparison opens the selected local session’s own timeline', ({visible, button, nav}, title) => {
    const panel = document.querySelector('[data-session-activity]');
    return button(title, nav)?.getAttribute('aria-current') === 'true' && visible(panel?.querySelector('[data-activity-timeline]')) &&
      panel.innerText.includes(title) && !visible(panel.querySelector('[aria-label="Session comparison"]'));
  }, third.title);
}

async function exerciseScale(contents, {clickButton, clickTab, evaluate, expectPage, mouseClick, pressKey, waitFor}, requests,
  {start, send, settled, timeline, sessionPoint, focusTimeline}) {
  const id = await start();
  let previous = {turn: null, revision: '0'};
  for (let turn = 1; turn <= turnCount; turn++) {
    await send(id, turn === 1 ? scaleTitle : `${scaleTitle}: pass ${turn}`);
    if (turn < turnCount) previous = await settled(id, previous.turn, previous.revision, `survey turn ${turn}`);
  }
  const large = await waitFor(async () => {
    const read = await timeline(id);
    return read.rows.some(row => row.kind === 'job' && row.context?.used === contextStart) && read;
  }, () => 'The 10k OMP fixture did not start its last worker');
  const first = large.rows[0];
  const last = large.rows.at(-1);
  assert.equal(large.rows.length, 10_000);
  assert.equal(large.rows.filter(row => row.kind === 'turn').length, turnCount);
  assert.equal(last.kind, 'job');
  assert.equal(large.rows.find(row => row.id === last.parent)?.kind, 'call');
  assert.ok(large.rows.some(row => row.kind === 'model' && row.started === undefined && row.ended === undefined));

  // Switch to a session which the Activity renderer has never read. Keep Chat
  // hidden so this measures the full Activity IPC snapshot, not a transcript.
  const target = await sessionPoint(scaleTitle);
  const initial = evaluate(contents, paintedActivity, first.id, null, contextWindow, scaleTitle);
  const loadStart = performance.now();
  mouseClick(contents, target);
  const loaded = await initial;
  const loadMs = performance.now() - loadStart;
  assert.ok(loaded.painted, 'The first row of the full 10k projection must paint');
  await expectPage(contents, 'the renderer reports the full 10,000 records', (_, count) => {
    const tree = document.querySelector('[data-activity-timeline]');
    const instructions = tree && document.getElementById(tree.getAttribute('aria-describedby'));
    return instructions?.innerText.includes(`${new Intl.NumberFormat().format(count)} records`);
  }, large.rows.length);

  // Navigate across the virtualized history using real keyboard input.
  await focusTimeline();
  const keyboard = evaluate(contents, paintedActivity, last.id, null, contextWindow);
  const keyStart = performance.now();
  pressKey(contents, 'End');
  pressKey(contents, 'Enter');
  const navigated = await keyboard;
  const keyMs = performance.now() - keyStart;
  assert.ok(navigated.painted, 'End must paint the last row of the 10k timeline');
  await expectPage(contents, 'Enter selects the last worker after End', observe, 'selected', last.id);
  await expectPage(contents, 'the 10k view displays the worker’s initial context', observe, 'context', contextStart, contextWindow);
  let peak = Math.max(loaded.peak, navigated.peak);
  const samples = [];
  const firstRequest = requests.length;
  for (let sample = 1; sample <= sampleCount; sample++) {
    const {used, window} = sampleContext(sample);
    const painted = evaluate(contents, paintedActivity, last.id, used, window);
    // Starts before the RPC frame is emitted. The control-file write, fixture
    // polling and the Chromium paint round-trip are included conservatively.
    const from = performance.now();
    await releaseSample(sample);
    const result = await painted;
    samples.push(performance.now() - from);
    assert.ok(result.painted, `Worker context sample ${sample} never painted`);
    peak = Math.max(peak, result.peak);
  }
  assert.ok(requests.slice(firstRequest).some(read => read.id === id && read.revision !== null), 'The live update must use a timeline cursor');
  const changed = await timeline(id, large.revision);
  assert.equal(changed.reset, false);
  assert.ok(changed.rows.length < 10 && changed.rows.some(row => row.id === last.id && row.context?.used === contextStart + sampleCount),
    'The live metadata must patch the existing worker, not rescan the 10k projected rows');
  samples.sort((a, b) => a - b);
  const p95 = samples[Math.ceil(samples.length * 0.95) - 1];
  console.log(`Session Activity 10k rows on ${process.platform} ${release()} ${process.arch}: initial ${loadMs.toFixed(1)} ms, ` +
    `keyboard End ${keyMs.toFixed(1)} ms, live p95 ${p95.toFixed(1)} ms (${samples.length} samples), peak ${peak} mounted rows`);
  assert.ok(peak <= 100, `Mounted ${peak} rows; budget is 100`);
  assert.ok(p95 < 200, `Live update p95 was ${p95.toFixed(1)} ms; budget is under 200 ms`);

  const withoutReads = async (sample, description) => {
    const count = () => requests.filter(read => read.id === id).length;
    const before = count();
    await releaseSample(sample);
    await waitFor(async () => (await timeline(id, changed.revision)).rows
      .some(row => row.id === last.id && row.context?.used === contextStart + sample), () => `OMP emitted no update after ${description}`);
    // The renderer coalesces structural changes before requesting its cursor.
    await delay(350);
    assert.equal(count(), before, `Activity must stop requesting the journal after ${description}`);
  };
  await clickTab(contents, 'decisions');
  await expectPage(contents, 'Activity hidden behind Decisions', observe, 'hidden');
  await withoutReads(sampleCount + 1, 'hiding');
  await clickTab(contents, activity);
  await expectPage(contents, 'the resumed view reads the metadata it missed while hidden', observe, 'context', contextStart + sampleCount + 1, contextWindow);
  await clickButton(contents, 'Close Session Activity', {pane: activity});
  await expectPage(contents, 'Activity was removed from the layout', observe, 'closed');
  await withoutReads(sampleCount + 2, 'closing');
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await serve();
