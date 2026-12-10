import assert from 'node:assert/strict';
import {cp, mkdtemp, readdir, rm, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join, sep} from 'node:path';
import {test} from 'node:test';

const binding = createRequire(import.meta.url)('./omgui_app.node');
const {answer, harnesses, interrupt, listSessions, send, shutdown, startSession, transcript} = binding;
const journals = new URL('../../crates/omgui-bus/tests/fixtures/journal/', import.meta.url);

async function temporaryDataDir(t) {
  const dataDir = await mkdtemp(join(tmpdir(), 'omgui-native-'));
  t.after(() => rm(dataDir, {recursive: true, force: true}));
  return dataDir;
}

test('native addon exposes the desktop operations and host shutdown only', () => {
  assert.deepEqual(Object.keys(binding).sort(), [
    'answer', 'harnesses', 'interrupt', 'listSessions', 'send', 'shutdown', 'startSession', 'transcript',
  ]);
});

test('listSessions returns no sessions without initializing a fresh data directory', async t => {
  const dataDir = await temporaryDataDir(t);
  const pending = listSessions(dataDir);
  assert.ok(pending instanceof Promise);
  const json = await pending;
  assert.equal(typeof json, 'string');
  assert.deepEqual(JSON.parse(json), []);
  assert.deepEqual(await readdir(dataDir), []);
});

test('history and transcript read journals added after an empty result', async t => {
  const dataDir = await temporaryDataDir(t);
  assert.deepEqual(JSON.parse(await listSessions(dataDir)), []);
  await assert.rejects(transcript(dataDir, 's'), /doesn't exist/);
  // The journal fixture contains a 40-patch session and a fork with no session root.
  await cp(journals, join(dataDir, 'sessions'), {recursive: true});

  const json = await listSessions(dataDir);
  assert.deepEqual(JSON.parse(json), [{
    id: 's',
    title: 'New session',
    project: null,
    harness: 'omp',
    node: 'node-key',
    waiting: false,
    bound: false,
    updated: 1_700_000_000_000,
    seq: 40,
  }]);
  const chat = JSON.parse(await transcript(dataDir, 's'));
  assert.ok(chat.messages.some(message => message.role === 'assistant'
    && message.text === 'tok0-0 tok0-1 tok0-2 tok0-3 tok0-4 '));
  assert.equal(chat.working, false);
  assert.deepEqual(chat.decisions, []);
  await assert.rejects(interrupt(dataDir, 's'), /isn't running/);
});

test('harnesses makes the saved production default the first choice', async t => {
  const dataDir = await temporaryDataDir(t);
  assert.equal(JSON.parse(await harnesses(dataDir))[0], 'omp');
  await writeFile(join(dataDir, 'config.toml'), 'version = 1\n[harness]\ndefault = "codex"\n');
  const registered = JSON.parse(await harnesses(dataDir));
  assert.equal(registered[0], 'codex');
  assert.ok(registered.includes('omp'));
  assert.deepEqual(await readdir(dataDir), ['config.toml']);
});

test('invalid session IDs and start arguments are rejected before opening the workspace', async t => {
  const dataDir = await temporaryDataDir(t);
  for (const id of ['', '../s', 'a/b', 'a\\b', 'a'.repeat(129)]) {
    for (const [operation, args] of [
      [transcript, []], [send, ['hello']], [interrupt, []], [answer, ['1', ['deny']]],
    ]) {
      await assert.rejects(operation(dataDir, id, ...args), /Invalid local session id/);
    }
  }
  await assert.rejects(send(dataDir, 's', ' \n '), /Enter a message/);
  await assert.rejects(startSession(dataDir, 'unknown', dataDir), /Unknown harness/);
  await assert.rejects(startSession(dataDir, 'omp', '.'), /absolute workspace folder/);
  assert.deepEqual(await readdir(dataDir), []);
});

test('shutdown fences subsequent access to the same workspace, including path aliases', async t => {
  const dataDir = await temporaryDataDir(t);
  const otherDir = await temporaryDataDir(t);
  await Promise.all([shutdown(dataDir), shutdown(`${dataDir}${sep}.`)]);
  await assert.rejects(startSession(`${dataDir}${sep}.`, 'omp', dataDir), /shut down/);
  await assert.rejects(send(dataDir, 's', 'hello'), /shut down/);
  assert.deepEqual(JSON.parse(await listSessions(otherDir)), []);
  assert.deepEqual(await readdir(dataDir), []);
});
