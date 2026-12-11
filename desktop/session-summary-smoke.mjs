import assert from 'node:assert/strict';
import {existsSync} from 'node:fs';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {createInterface} from 'node:readline';
import {setTimeout as delay} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';

const prompt = 'Inspect the orchard in the background';
const reply = 'The orchard check is underway.';
const progressGate = 'summary-release-progress';
const finishGate = 'summary-release-finish';

// The fake owns only the OMP RPC endpoint. The adapter, journal, native
// session-change feed and Electron sidebar all run normally.
async function serve() {
  if (!process.argv.includes('rpc-ui')) { console.log('omp 19.0.0'); return; }
  const root = process.env.OMGUI_SMOKE_ROOT;
  assert.equal(process.cwd(), join(root, 'orchard'));
  const emit = frame => console.log(JSON.stringify(frame));
  const lifecycle = status => emit({type: 'subagent_lifecycle', payload: {id: 'summary-worker', agent: 'builder', status}});
  const assistant = {role: 'assistant'};
  const messageId = 'orchard-reply';
  const update = event => emit({
    type: 'message_update', messageId, message: assistant, assistantMessageEvent: {contentIndex: 0, ...event},
  });
  async function gate(name) {
    for (let attempt = 0; !existsSync(join(root, name)); attempt++) {
      assert.ok(attempt < 350, `Smoke did not release ${name}`);
      await delay(25);
    }
  }
  emit({type: 'ready', protocolVersion: 1, supportedProtocolVersions: [1, 2], maxFrameBytes: 1048576});
  for await (const line of createInterface({input: process.stdin, crlfDelay: Infinity})) {
    const {type, id, message} = JSON.parse(line);
    const answer = data => emit({type: 'response', id, command: type, success: true, data});
    if (type === 'negotiate_protocol') answer({protocolVersion: 2});
    else if (type === 'get_state') answer({sessionId: 'summary-smoke', isStreaming: false});
    else if (type === 'prompt' && message !== '/rename') {
      assert.equal(message, prompt);
      answer({agentInvoked: true});
      emit({type: 'agent_start'});
      emit({type: 'message_start', message: {role: 'user', content: message}});
      lifecycle('started');
      emit({type: 'message_start', messageId, message: assistant});
      update({type: 'text_start'});
      update({type: 'text_delta', delta: reply});
      await gate(progressGate);
      emit({type: 'subagent_progress', payload: {
        progress: {id: 'summary-worker', contextTokens: 42, contextWindow: 400},
      }});
      await gate(finishGate);
      update({type: 'text_end', content: reply});
      emit({type: 'message_end', messageId, message: {...assistant, content: [{type: 'text', text: reply}]}});
      lifecycle('completed');
      emit({type: 'prompt_result', id, status: 'completed', agentInvoked: true});
    } else answer(type === 'prompt' ? {agentInvoked: false} : {});
  }
}

export async function exerciseSessionSummary(window, native, data, {clickButton, expectPage, waitFor}) {
  const root = process.env.OMGUI_SMOKE_ROOT;
  const contents = window.webContents;
  const id = await native.startSession(data, 'omp', join(root, 'orchard'));
  const row = async () => JSON.parse(await native.listSessions(data)).find(row => row.id === id);
  const transcript = async () => JSON.parse(await native.transcript(data, id));
  const running = ({button, nav}, title) => button(title, nav)?.getAttribute('aria-description') === 'Running';
  assert.equal((await native.send(data, id, prompt)).state, 'accepted');
  await expectPage(contents, 'the live session in the sidebar', running, prompt);
  await clickButton(contents, prompt, 'nav');
  await expectPage(contents, 'the background worker reply', ({hasMessage}, text) => hasMessage(text), reply);
  const before = await row();
  assert.equal(before.working, true);
  await writeFile(join(root, progressGate), '');
  const during = await waitFor(async () => {
    const current = await row();
    return current.seq >= before.seq + 2 && current;
  }, () => 'OMP progress never advanced the journal revision');
  assert.deepEqual(during, {...before, seq: during.seq}, 'Only the canonical revision changes on progress');
  await expectPage(contents, 'the same running sidebar entry after progress', running, prompt);

  await writeFile(join(root, finishGate), '');
  const after = await waitFor(async () => {
    const current = await row();
    return !current.working && current.updated > before.updated && current;
  }, () => 'The completed turn did not refresh the live summary');
  assert.ok(after.seq > during.seq);
  await expectPage(contents, 'the sidebar notification for completion', ({button, nav}, title) => {
    const session = button(title, nav);
    return session && session.getAttribute('aria-description') !== 'Running';
  }, prompt);
  assert.ok((await transcript()).messages.some(message => message.role === 'assistant' && message.text.includes(reply)));
  await native.shutdown(data);
  console.log('Desktop session summary smoke passed: OMP progress advanced the revision without changing the running row; completion refreshed the sidebar');
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await serve();
