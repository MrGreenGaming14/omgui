import assert from 'node:assert/strict';
import {appendFileSync, existsSync, readFileSync, writeFileSync} from 'node:fs';
import {join, sep} from 'node:path';
import {createInterface} from 'node:readline';
import {setTimeout as delay} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';
import {localImageReply, localImageTurn} from '../../../desktop/features/images/verify/image.mjs';
import {chatHistoryReply, compactChat, liveChat} from './chat.mjs';

export const orchard = {
  prompt: 'Plan the orchard pilot',
  reply: 'The east beds are a good place to start. Keep the first planting small and record how much water it uses.',
};
export const station = {
  prompt: 'Map the station routes',
  reply: 'Use the north entrance as the reference point, then compare the two paths to the platforms.',
};
export const standaloneProjectSmoke = {
  prompt: 'Describe the standalone worksheet',
  reply: 'The worksheet belongs to this chat, not to a saved project.',
};
export const repairedProjectSmoke = {
  prompt: 'Check the relocated orchard',
  reply: 'The relocated orchard is ready for the next planting.',
};
export const activityTurn = {
  prompt: 'Review the orchard checklist',
  reply: 'The checklist covers irrigation, shade, and soil. The first check is to record the water use in the east beds.',
};
export const feedbackTurn = 'Inspect the station timetable';
export const streamingTurn = {
  prompt: 'Report on the orchard watering check',
  chunks: ['The east beds are ready', ' for planting.', ' The drip lines are clear', ' and the soil is moist.'],
};
export const interruptTurn = {
  prompt: 'Pause this route survey',
  reply: 'I have started the route survey.',
};
export const seedInterruptTurn = {
  prompt: 'Pause this seed turn',
  reply: 'The seed turn is ready to stop.',
};
export const backgroundTurn = {
  prompt: 'Continue the survey in the background',
  reply: 'I have started counting the stops.',
  finished: 'The survey is complete.',
  release: 'finish-background-survey',
};
export const queuedSurvey = {...backgroundTurn, prompt: 'Count the stops without pausing for questions'};
export const backgroundQuestion = {
  id: 'background-color-question',
  title: 'Color',
  text: 'Which color should I use?',
  release: 'ask-background-color',
  releaseProgress: 'show-background-progress',
  progress: 'The route count is ready.',
};
export const steeringTurn = {
  prompt: 'Inspect the orchard watering plan',
  focus: 'west beds',
  tool: 'read',
  releaseTool: 'finish-watering-plan-read',
  releaseTurn: 'finish-watering-plan-turn',
  nextReply: focus => `I’ll check only the ${focus} in the watering plan.`,
};
export const approvalTurn = {
  prompt: 'What should we check before planting?',
  partial: 'I’ll check the planting notes first.',
  remainder: '\n\nWe can continue without the file. Check the drip lines, mark the shaded plots, and mulch the new beds after planting.',
  command: 'cat planting-notes.txt',
};
export const approvalId = 'smoke-approval';
export const keyboardApprovals = [
  {id: 'keyboard-approval-allow', prompt: 'Check the sample project folder', command: 'pwd', decision: 'accept'},
  {id: 'keyboard-approval-deny', prompt: 'Print the approval test marker', command: 'printf QA_APPROVAL', decision: 'decline'},
  {id: 'keyboard-approval-with-form', prompt: 'Check the folder and ask which bed to sample', command: 'pwd', decision: 'accept'},
];
export const approvalQuestion = {id: 'approval-question', title: 'Orchard sample', text: 'Which bed should we sample?'};
export const approvalForm = {id: 'approval-form', title: 'Bed preference'};
export const alternateModel = {model: 'offline-alternate', displayName: 'Alternate smoke model'};
export const protocolLog = root => join(root, 'codex.jsonl');

async function serve() {
  if (process.argv.length === 3 && process.argv[2] === '--version') {
    console.log('codex-cli 0.170.0');
    return;
  }
  assert.deepEqual(process.argv.slice(-3), ['app-server', '--listen', 'stdio://']);
  const root = process.env.OMGUI_SMOKE_ROOT;
  const interactive = process.env.OMGUI_INTERACTIVE === '1';
  assert.ok(root && (interactive ? process.cwd().startsWith(root + sep) :
    ['orchard', 'station', 'standalone', 'orchard-replacement'].some(name => process.cwd() === join(root, name))));
  const log = protocolLog(root);
  const threadFile = join(process.cwd(), '.smoke-codex-thread');
  const emit = frame => process.stdout.write(`${JSON.stringify(frame)}\n`);
  const result = (id, payload = {}) => emit({id, result: payload});
  const notify = (method, params) => emit({method, params: {threadId, ...params}});
  const logFrame = frame => appendFileSync(log, `${JSON.stringify(frame)}\n`);
  let initialized = false;
  let threadId;
  let turnNumber = 0;
  let active;

  function delta(text) {
    notify('item/agentMessage/delta', {turnId: active.id, itemId: active.itemId, delta: text});
  }

  function finish(status, text) {
    if (text !== undefined) {
      notify('item/completed', {turnId: active.id, item: {id: active.itemId, type: 'agentMessage', text}});
    }
    if (process.env.OMGUI_SMOKE_USAGE === '1' && process.cwd() === join(root, 'orchard') && active.prompt === orchard.prompt) {
      notify('thread/tokenUsage/updated', {tokenUsage: {last: {inputTokens: 12, outputTokens: 5, cachedInputTokens: 0, cacheWriteInputTokens: 0}}});
    }
    notify('turn/completed', {turn: {id: active.id, status}});
    active = undefined;
  }

  async function checkpoint(name) {
    while (!existsSync(join(root, name))) {
      assert.ok(!disconnected, `App disconnected before harness checkpoint: ${name}`);
      await delay(25);
    }
  }

  async function inspectWateringPlan() {
    const turnId = active.id;
    const item = {id: 'watering-plan-read', type: 'dynamicToolCall', tool: steeringTurn.tool, arguments: {path: 'watering-plan.md'}};
    notify('item/started', {turnId, item});
    await checkpoint(steeringTurn.releaseTool);
    logFrame({event: 'watering-tool-completed', turnId});
    notify('item/completed', {turnId, item: {...item, success: true, contentItems: [
      {type: 'inputText', text: 'Watering plan: east beds, west beds.'},
    ]}});
    const input = active.steering;
    assert.ok(input, 'The next model step needs the steer submitted during the tool');
    notify('item/completed', {turnId, item: {id: 'watering-steer', type: 'userMessage', content: input}});
    const focus = /^Focus on: (.+)$/.exec(input[0].text)?.[1];
    assert.ok(focus);
    const reply = steeringTurn.nextReply(focus);
    logFrame({event: 'watering-model-step', turnId, focus});
    delta(reply);
    await checkpoint(steeringTurn.releaseTurn);
    logFrame({event: 'watering-turn-completed', turnId});
    finish('completed', reply);
  }

  let disconnected = false;
  process.stdin.once('close', () => { disconnected = true; });
  for await (const line of createInterface({input: process.stdin, crlfDelay: Infinity})) {
    const frame = JSON.parse(line);
    logFrame(frame);
    const {id, method, params} = frame;
    switch (method) {
      case 'initialize':
        assert.equal(params.clientInfo.name, 'omgui');
        result(id);
        break;
      case 'initialized':
        initialized = true;
        break;
      case 'thread/start':
      case 'thread/resume':
        assert.ok(initialized && !threadId);
        assert.equal(params.cwd, process.cwd());
        if (method === 'thread/start') {
          threadId = `smoke-thread-${process.pid}`;
          if (!interactive) writeFileSync(threadFile, threadId);
        } else {
          threadId = interactive ? params.threadId : readFileSync(threadFile, 'utf8');
          assert.equal(params.threadId, threadId);
        }
        result(id, {thread: {id: threadId}, model: params.model ?? 'offline-smoke',
          approvalPolicy: params.approvalPolicy, approvalsReviewer: params.approvalsReviewer,
          sandbox: {type: {'workspace-write': 'workspaceWrite', 'read-only': 'readOnly', 'danger-full-access': 'dangerFullAccess'}[params.sandbox]}});
        break;
      case 'turn/start': {
        assert.ok(threadId && !active);
        assert.equal(params.threadId, threadId);
        const [input] = params.input;
        assert.equal(input.type, 'text');
        const text = input.text;
        const images = params.input.slice(1).map(item => {
          assert.equal(item.type, 'localImage');
          return readFileSync(item.path).toString('base64');
        });
        if (images.length) appendFileSync(log, `${JSON.stringify({event: 'local-images', images})}\n`);
        if (!text) assert.ok(images.length, 'An image-only turn must carry an image');
        active = {id: `turn-${process.pid}-${++turnNumber}`, itemId: `message-${turnNumber}`, prompt: text};
        result(id, {turn: {id: active.id, status: 'inProgress'}});
        notify('turn/started', {turn: {id: active.id, status: 'inProgress'}});
        if (interactive) {
          const reply = `Offline fixture reply: ${text}`;
          delta(reply);
          finish('completed', reply);
        } else if (images.length) {
          finish('completed');
        } else if (text === localImageTurn.prompt) {
          finish('completed', localImageReply(process.cwd()));
        } else if (text === orchard.prompt && process.env.OMGUI_SMOKE_THEMES === '1') {
          notify('turn/plan/updated', {turnId: active.id, plan: [
            {step: 'Survey the east beds', status: 'completed'},
            {step: 'Lay the drip lines', status: 'inProgress'},
            {step: 'Plant the first rows', status: 'pending'},
            {step: 'Record weekly water use', status: 'pending'},
            {step: 'Review the harvest', status: 'pending'},
          ]});
          const weeks = Array.from({length: 24}, (_, i) =>
            `Week ${i + 1}: Walk every bed at dawn, note the soil moisture and shade, and compare the drip line flow with the previous week.`);
          finish('completed', `${orchard.reply}\n\n${weeks.join(' ')}`);
        } else if (text === streamingTurn.prompt) {
          for (const [index, chunk] of streamingTurn.chunks.entries()) {
            await checkpoint(`stream-${index}`);
            delta(chunk);
          }
          await checkpoint('stream-finish');
          finish('completed', streamingTurn.chunks.join(''));
        } else if (text === feedbackTurn) {
          notify('item/reasoning/summaryTextDelta', {turnId: active.id, itemId: 'plan', delta: 'Compare arrival times.'});
          await checkpoint('read-timetable');
          notify('item/completed', {turnId: active.id, item: {id: 'plan', type: 'reasoning', summary: ['Compare arrival times.']}});
          const item = {id: 'read', type: 'dynamicToolCall', tool: 'read', arguments: {path: 'timetable.md'}};
          notify('item/started', {turnId: active.id, item});
          await checkpoint('retry-provider');
          notify('item/completed', {turnId: active.id, item: {...item, success: true, contentItems: []}});
          notify('error', {turnId: active.id, willRetry: true, error: {message: 'Connection to the provider timed out'}});
          await checkpoint('exit-harness');
          appendFileSync(log, `${JSON.stringify({event: 'unexpected-exit', threadId})}\n`);
          process.exit(23);
        } else if (text === activityTurn.prompt) {
          const call = (item, elapsed, result) => {
            const startedAtMs = Date.now();
            notify('item/started', {turnId: active.id, item: {...item, startedAtMs}});
            notify('item/completed', {turnId: active.id, item: {...item, ...result, completedAtMs: startedAtMs + elapsed}});
          };
          call({id: 'checklist-read', type: 'dynamicToolCall', tool: 'read', arguments: {path: 'orchard-checklist.md'}}, 4, {
            success: true,
            contentItems: Array.from({length: 20}, (_, index) => ({
              type: 'inputText', text: `Bed ${index + 1}: record water use, shade, and soil moisture.`,
            })),
          });
          call({id: 'checklist-search', type: 'dynamicToolCall', tool: 'grep', arguments: {pattern: 'water use', path: 'orchard-checklist.md'}}, 8, {
            success: true, contentItems: [{type: 'inputText', text: 'orchard-checklist.md:1:Bed 1: record water use'}],
          });
          notify('item/completed', {turnId: active.id, item: {
            id: 'checklist-thought', type: 'reasoning', summary: ['I should verify the irrigation note before reporting the result.'],
          }});
          call({id: 'checklist-command', type: 'commandExecution', command: 'wc -l orchard-checklist.md', cwd: process.cwd()}, 12, {
            status: 'completed', exitCode: 0, aggregatedOutput: '20 orchard-checklist.md\n',
          });
          finish('completed', activityTurn.reply);
        } else if (text === approvalTurn.prompt) {
          delta(approvalTurn.partial);
          emit({id: approvalId, method: 'item/commandExecution/requestApproval', params: {
            threadId, turnId: active.id, itemId: 'planting-notes', command: approvalTurn.command,
          }});
        } else if (keyboardApprovals.some(approval => approval.prompt === text)) {
          const approval = keyboardApprovals.find(entry => entry.prompt === text);
          const turnId = active.id;
          void checkpoint(approval.id).then(() => {
            emit({id: approval.id, method: 'item/commandExecution/requestApproval', params: {
              threadId, turnId, itemId: approval.id, command: approval.command,
            }});
            if (approval.decision === 'decline') {
              emit({id: approvalQuestion.id, method: 'item/tool/requestUserInput', params: {
                threadId, turnId, itemId: approvalQuestion.id, questions: [{
                  id: 'bed', header: approvalQuestion.title, question: approvalQuestion.text,
                  options: [{label: 'East', description: 'East bed'}, {label: 'West', description: 'West bed'}],
                }],
              }});
            }
            if (approval.id === keyboardApprovals[2].id) {
              emit({id: approvalForm.id, method: 'mcpServer/elicitation/request', params: {
                threadId, turnId, itemId: approvalForm.id, mode: 'form', serverName: approvalForm.title,
                message: 'Choose a bed to sample.',
                requestedSchema: {properties: {bed: {title: 'Bed', enum: ['East', 'West']}}, required: ['bed']},
              }});
            }
          });
        } else if (text === steeringTurn.prompt) {
          void inspectWateringPlan();
        } else if (text === queuedSurvey.prompt) {
          delta(queuedSurvey.reply);
          await checkpoint(queuedSurvey.release);
          delta(`\n\n${queuedSurvey.finished}`);
          finish('completed', `${queuedSurvey.reply}\n\n${queuedSurvey.finished}`);
        } else if (text === backgroundTurn.prompt) {
          delta(backgroundTurn.reply);
          await checkpoint(backgroundQuestion.release);
          emit({id: backgroundQuestion.id, method: 'item/tool/requestUserInput', params: {
            threadId, turnId: active.id, itemId: backgroundQuestion.id,
            questions: [{id: 'color', header: backgroundQuestion.title, question: backgroundQuestion.text, options: []}],
          }});
          await checkpoint(backgroundQuestion.releaseProgress);
          notify('item/completed', {turnId: active.id, item: {
            id: 'survey-progress', type: 'agentMessage', text: backgroundQuestion.progress,
          }});
        } else if (text === liveChat.prompt) {
          delta(liveChat.first);
          await checkpoint(liveChat.release);
          delta(liveChat.growth);
          await checkpoint(liveChat.finish);
          finish('completed', liveChat.first + liveChat.growth);
        } else if (text === compactChat.prompt) {
          delta(compactChat.reply);
          finish('completed', compactChat.reply);
        } else if (text.startsWith('Archive sample ')) {
          const reply = chatHistoryReply(text);
          assert.ok(reply, `Invalid chat history sample: ${text}`);
          delta(reply);
          finish('completed', reply);
        } else {
          const entry = [orchard, station, standaloneProjectSmoke, repairedProjectSmoke, interruptTurn, seedInterruptTurn]
            .find(candidate => candidate.prompt === text);
          assert.ok(entry, `Unexpected prompt: ${text}`);
          delta(entry.reply);
          if (entry !== interruptTurn && entry !== seedInterruptTurn) finish('completed', entry.reply);
        }
        break;
      }
      case 'turn/steer':
        assert.equal(active?.prompt, steeringTurn.prompt, 'Steer must target the active watering turn');
        assert.equal(params.threadId, threadId);
        assert.equal(params.expectedTurnId, active.id);
        assert.ok(!active.steering && !existsSync(join(root, steeringTurn.releaseTool)), 'Submit once, before the tool finishes');
        assert.equal(params.input[0]?.type, 'text');
        active.steering = params.input;
        result(id, {turnId: active.id});
        break;
      case 'turn/interrupt': {
        assert.ok([interruptTurn, seedInterruptTurn].some(entry => entry.prompt === active?.prompt),
          `Unexpected interrupt for ${active?.prompt}`);
        assert.deepEqual(params, {threadId, turnId: active.id});
        result(id);
        finish('interrupted');
        break;
      }
      case undefined:
        if (id === backgroundQuestion.id) {
          assert.equal(active?.prompt, backgroundTurn.prompt);
          assert.deepEqual(frame.result, {answers: {color: {answers: []}}});
          await checkpoint(backgroundTurn.release);
          delta(`\n\n${backgroundTurn.finished}`);
          finish('completed', `${backgroundTurn.reply}\n\n${backgroundTurn.finished}`);
          break;
        }
        if (id === approvalQuestion.id) {
          assert.equal(active?.prompt, keyboardApprovals[1].prompt);
          assert.ok(active.approvalAnswered);
          assert.deepEqual(frame.result, {answers: {bed: {answers: ['2']}}});
          finish('completed', 'The sample question was answered.');
          break;
        }
        if (id === approvalForm.id) {
          assert.equal(active?.prompt, keyboardApprovals[2].prompt);
          if (frame.result.action === 'accept') {
            assert.ok(active.approvalAnswered);
            assert.deepEqual(frame.result, {action: 'accept', content: {bed: 'East'}});
          }
          finish('completed', 'The bed choice was answered.');
          break;
        }
        const keyed = keyboardApprovals.find(approval => approval.id === id);
        if (keyed) {
          assert.equal(active?.prompt, keyed.prompt);
          assert.deepEqual(frame.result, {decision: keyed.decision});
          if (keyed.id === keyboardApprovals[0].id) finish('completed', 'The sample folder was approved.');
          else active.approvalAnswered = true;
          break;
        }
        assert.equal(active?.prompt, approvalTurn.prompt);
        assert.equal(id, approvalId);
        assert.deepEqual(frame.result, {decision: 'decline'});
        delta(approvalTurn.remainder);
        finish('completed', approvalTurn.partial + approvalTurn.remainder);
        break;
      case 'model/list':
        assert.ok(threadId, 'Load models only after the native thread has attached');
        result(id, {data: [{model: 'offline-smoke', displayName: 'Default smoke model'}, alternateModel]});
        break;
      default:
        assert.fail(`Unexpected Codex request: ${method}`);
    }
  }
  assert.ok(threadId && !active, 'Harness stdin closed during an active turn');
  appendFileSync(log, `${JSON.stringify({event: 'stdin-closed', threadId})}\n`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await serve();