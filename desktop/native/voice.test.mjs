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
const supported = basename(process.argv[1]) === 'omp-live';
const write = frame => process.stdout.write(JSON.stringify(frame) + '\\n');
write({type: 'ready', protocolVersion: 2});
let live = false;
createInterface({ input: process.stdin }).on('line', line => {
  const {type, id, muted} = JSON.parse(line);
  const reply = (data = null) => write({type: 'response', command: type, id, success: true, data});
  const fail = error => write({type: 'response', command: type, id, success: false, error});
  switch (type) {
    case 'live_start':
      if (!supported || live) return fail('Cannot start live voice');
      live = true;
      reply({voice: 'sol'});
      write({type: 'live_phase', phase: 'listening'});
      write({type: 'live_levels', input: 0.5, output: 0.25});
      write({type: 'live_transcript', role: 'assistant', turn: 2, text: 'Private live speech', final: true});
      return;
    case 'live_stop':
      if (!supported) return fail('Unknown command: live_stop');
      if (live) write({type: 'live_end'});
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

const token = number => number.toString(16).padStart(32, '0');

test('live voice uses the local OMP binding, fences overlapping captures and does not journal speech',
  {skip: process.platform === 'win32', timeout: 10_000}, async () => {
    const root = await mkdtemp(join(tmpdir(), 'omgui-voice-'));
    let dataDir, oldDir, history;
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
      const heard = await until(() => read(token(1)), status => status?.turns.length && status.voice);
      assert.deepEqual(heard.turns, [{role: 'assistant', turn: '2', text: 'Private live speech', isFinal: true}]);
      assert.deepEqual([heard.input, heard.output], [0.5, 0.25]);
      await assert.rejects(voiceStart(oldDir, old, token(2)), /microphone is in use/);
      await voiceStop(dataDir, id, token(2)); // a stale cleanup must not stop the current capture
      await voiceMute(dataDir, id, token(1), true);
      await until(() => read(token(1)), status => status?.muted && !status.mutePending);
      await voiceStop(dataDir, id, token(1));
      const ended = await read(token(1));
      assert.equal(ended.phase, 'ended');
      assert.deepEqual(ended.turns, []);
      assert.deepEqual(JSON.parse(await transcript(dataDir, id)).messages, initial);

      await voiceStart(oldDir, old, token(2));
      const unsupported = await until(async () => JSON.parse(await voiceStatus(oldDir, old, token(2)) ?? 'null'),
        status => status?.phase === 'ended');
      assert.match(unsupported.error, /does not support live voice/);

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
    } finally {
      await Promise.all([dataDir, oldDir, history].filter(Boolean).map(path => shutdown(path)));
      await rm(root, {recursive: true, force: true});
    }
  });
