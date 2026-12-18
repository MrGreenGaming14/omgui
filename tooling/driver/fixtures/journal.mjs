import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {join} from 'node:path';
import {addon, appData} from '../isolation.mjs';
import {waitFor} from '../ui.mjs';
import {orchard, station, seedInterruptTurn, protocolLog} from './codex.mjs';

export async function protocolFrames(root = process.env.OMGUI_SMOKE_ROOT) {
  const lines = (await readFile(protocolLog(root), 'utf8')).trim();
  return lines ? lines.split('\n').map(line => JSON.parse(line)) : [];
}

export async function assertStopped(root, allowUnexpected = false) {
  const frames = await protocolFrames(root);
  const resumed = frames.filter(frame => frame.method === 'thread/resume').map(frame => frame.params.threadId);
  const stopped = frames.filter(frame => frame.event === 'stdin-closed' || (allowUnexpected && frame.event === 'unexpected-exit')).map(frame => frame.threadId);
  assert.deepEqual(stopped.sort(), resumed.sort(), 'Every resumed harness must exit');
  return frames;
}

export async function seed(check) {
  const root = process.env.OMGUI_SMOKE_ROOT;
  assert.ok(root, 'Use node tooling/omgui-dev.mjs verify to seed an isolated journal');
  const native = addon();
  const data = appData();
  if (check.seed) {
    try {
      return await check.seed(native, data, root, waitFor);
    } finally {
      await native.shutdown(data);
    }
  }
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
    const turns = check.turns ?? 1;
    for (let i = 0; i < turns; i++) {
      await native.send({dataDir: data, id: orchardId, text: orchard.prompt});
      await expectReply(orchardId, orchard.reply, false);
    }
    if (check.seedOrchard) await check.seedOrchard({native, data, root, orchardId, expectReply});
    await native.send({dataDir: data, id: stationId, text: station.prompt});
    await expectReply(stationId, station.reply, false);
    await native.send({dataDir: data, id: stationId, text: seedInterruptTurn.prompt});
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
