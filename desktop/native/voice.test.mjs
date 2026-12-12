import assert from 'node:assert/strict';
import {cp, mkdir, mkdtemp, rm, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {setTimeout as delay} from 'node:timers/promises';

const {shutdown, startSession, transcript, voiceAvailable, voiceStart, voiceStatus, voiceMute, voiceStop} =
  createRequire(import.meta.url)('./omgui_app.node');

// Only the child executable is a fixture. Frames use the installed adapter's
// OMP rpc-ui protocol; the real journal, capture coordinator and N-API run here.
const omp = `#!/usr/bin/env node
const {createInterface} = require('node:readline');
const {basename} = require('node:path');
if (!process.argv.includes('rpc-ui')) process.exit(0);
const name = basename(process.argv[1]);
const supported = name === 'omp-live' || name === 'omp-nostop';
const write = frame => process.stdout.write(JSON.stringify(frame) + '\\n');
write({type: 'ready', protocolVersion: 2});
let live = false;
createInterface({ input: process.stdin }).on('line', line => {
  const {type, id, muted, sdpOffer} = JSON.parse(line);
  const reply = (data = null) => write({type: 'response', command: type, id, success: true, data});
  const fail = error => write({type: 'response', command: type, id, success: false, error});
  switch (type) {
    case 'live_connect':
      if (!supported || live || sdpOffer !== 'local offer') return fail('Unexpected live offer');
      live = true;
      reply({voice: 'sol', sdpAnswer: 'remote answer'});
      return write({type: 'live_phase', phase: 'listening'});
    case 'live_start':
      if (!supported || live) return fail('Cannot start live voice');
      live = true;
      reply({voice: 'sol'});
      write({type: 'live_phase', phase: 'listening'});
      write({type: 'live_levels', input: 0.5, output: 0.25});
      write({type: 'live_transcript', role: 'assistant', turn: 2, text: 'Private', final: false});
      for (let turn = 1; turn <= 8; turn++) {
        write({type: 'live_transcript', role: 'user', turn, text: 'draft ' + turn, final: false});
        write({type: 'live_transcript', role: 'user', turn, text: 'Private user ' + turn, final: true});
        write({type: 'live_transcript', role: 'user', turn, text: 'late partial', final: false});
      }
      write({type: 'live_transcript', role: 'assistant', turn: 2, text: 'Private live speech', final: true});
      return;
    case 'live_stop':
      if (!supported) return fail('Unknown command: live_stop');
      if (name === 'omp-nostop' && live) return fail('stop refused');
      if (live) {
        write({type: 'live_transcript', role: 'assistant', turn: 99, text: 'Closing words', final: true});
        write({type: 'live_transcript', role: 'assistant', turn: 100, text: 'cut off', final: false});
        write({type: 'live_end'});
      }
      live = false;
      return reply();
    case 'live_mute':
      if (!live) return fail('Live voice is not running');
      write({type: 'live_phase', phase: muted ? 'muted' : 'listening'});
      return reply({muted});
    case 'get_state': return reply({sessionId: 'native-voice', sessionFile: 'native.jsonl', isStreaming: false});
    case 'negotiate_protocol':
    case 'set_ask_dialog':
    case 'set_event_filter':
    case 'set_host_tools':
    case 'set_subagent_subscription': return reply({});
    default: return fail('Unexpected command: ' + type);
  }
});
`;

async function until(read, accepts) {
  const deadline = performance.now() + 3000;
  do {
    const result = await read();
    if (accepts(result)) return result;
    await delay(20);
  } while (performance.now() < deadline);
  assert.fail('Timed out waiting for a live voice state');
}

async function workspace(root, name) {
  const executable = join(root, name);
  const dataDir = join(root, `${name}-data`);
  await mkdir(dataDir);
  await writeFile(executable, omp, {mode: 0o700});
  await writeFile(join(dataDir, 'config.toml'), `version = 1\n[harness.executables]\nomp = ${JSON.stringify(executable)}\n`);
  return dataDir;
}

async function collect(read, delivered, accepts) {
  await until(async () => {
    const status = await read();
    delivered.push(...(status?.turns ?? []));
    return status;
  }, status => accepts(status, delivered));
}

const token = number => number.toString(16).padStart(32, '0');

test('live voice uses the local OMP binding, fences overlapping captures and does not journal speech',
  {skip: process.platform === 'win32', timeout: 10_000}, async () => {
    const root = await mkdtemp(join(tmpdir(), 'omgui-voice-'));
    let dataDir, oldDir, history, refusing;
    try {
      dataDir = await workspace(root, 'omp-live');
      oldDir = await workspace(root, 'omp-old');
      assert.equal(await voiceAvailable(dataDir, 'nonexistent'), false);
      const id = await startSession(dataDir, 'omp', root);
      const old = await startSession(oldDir, 'omp', root);
      assert.equal(await voiceAvailable(dataDir, id), true);
      assert.equal(await voiceAvailable(oldDir, old), false);
      const initial = JSON.parse(await transcript(dataDir, id)).messages;
      const read = async idToken => JSON.parse(await voiceStatus(dataDir, id, idToken) ?? 'null');

      await voiceStart(dataDir, id, token(1));
      const delivered = [];
      let heard;
      await collect(() => read(token(1)), delivered, status => {
        heard = status ?? heard;
        const finals = delivered.filter(turn => turn.isFinal);
        return finals.length >= 9 && status?.voice;
      });
      const finals = delivered.filter(turn => turn.isFinal).map(({role, turn, text}) => `${role}:${turn}:${text}`).sort();
      assert.deepEqual(finals, [
        'assistant:2:Private live speech',
        ...Array.from({length: 8}, (_, index) => `user:${index + 1}:Private user ${index + 1}`),
      ].sort());
      assert.equal(delivered.some(turn => turn.text === 'late partial'), false);
      assert.equal(heard.started, true);
      assert.deepEqual([heard.input, heard.output], [0.5, 0.25]);
      await delay(100);
      assert.deepEqual((await read(token(1))).turns, []);
      await assert.rejects(voiceStart(oldDir, old, token(2)), /microphone is in use/);
      assert.equal(await voiceStop(dataDir, id, token(2)), null); // a stale cleanup must not stop the current capture
      await voiceMute(dataDir, id, token(1), true);
      await until(() => read(token(1)), status => status?.muted && !status.mutePending);
      const stopped = JSON.parse(await voiceStop(dataDir, id, token(1)));
      assert.equal(stopped.phase, 'ended');
      assert.equal(stopped.started, true);
      assert.equal(stopped.error, null);
      assert.equal(stopped.voice, null);
      assert.deepEqual([stopped.input, stopped.output], [0, 0]);
      assert.deepEqual(stopped.turns, [{role: 'assistant', turn: '99', text: 'Closing words', isFinal: true}]);
      const ended = await read(token(1));
      assert.equal(ended.phase, 'ended');
      assert.deepEqual(ended.turns, []);
      assert.deepEqual(JSON.parse(await transcript(dataDir, id)).messages, initial);

      await voiceStart(dataDir, id, token(5), 'local offer');
      const connected = await until(() => read(token(5)), status => status?.voice);
      assert.equal(connected.sdpAnswer, 'remote answer');
      assert.equal((await read(token(5))).sdpAnswer, undefined);
      await voiceStop(dataDir, id, token(5));
      assert.deepEqual(JSON.parse(await transcript(dataDir, id)).messages, initial);

      await voiceStart(oldDir, old, token(2));
      const unsupported = await until(async () => JSON.parse(await voiceStatus(oldDir, old, token(2)) ?? 'null'),
        status => status?.phase === 'ended');
      assert.match(unsupported.error, /does not support live voice/);
      assert.equal(unsupported.started, false);
      const failed = JSON.parse(await voiceStop(oldDir, old, token(2)));
      assert.equal(failed.phase, 'ended');
      assert.equal(failed.started, false);
      assert.match(failed.error, /does not support live voice/);

      // Exercise the same native entrypoint a fresh Electron runtime uses for
      // local history, where no binding exists yet.
      await shutdown(dataDir);
      history = join(root, 'saved');
      await mkdir(history);
      await cp(join(dataDir, 'config.toml'), join(history, 'config.toml'));
      await cp(join(dataDir, 'sessions'), join(history, 'sessions'), {recursive: true});
      assert.equal(await voiceAvailable(history, id), true);
      await voiceStart(history, id, token(3));
      await until(async () => JSON.parse(await voiceStatus(history, id, token(3)) ?? 'null'),
        status => status?.phase === 'listening' && status.voice);
      await voiceStop(history, id, token(3));

      refusing = await workspace(root, 'omp-nostop');
      const refused = await startSession(refusing, 'omp', root);
      await voiceStart(refusing, refused, token(4));
      await until(async () => JSON.parse(await voiceStatus(refusing, refused, token(4)) ?? 'null'),
        status => status?.phase === 'listening' && status.voice);
      const refusal = JSON.parse(await voiceStop(refusing, refused, token(4)));
      assert.equal(refusal.phase, 'ended');
      assert.equal(refusal.started, true);
      assert.match(refusal.error, /Stop live voice/);
    } finally {
      await Promise.all([dataDir, oldDir, history, refusing].filter(Boolean).map(path => shutdown(path)));
      await rm(root, {recursive: true, force: true});
    }
  });
