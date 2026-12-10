import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {cp, mkdir, mkdtemp, readFile, readdir, realpath, rm, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {isAbsolute, join, relative, sep} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {promisify} from 'node:util';
import {orchard, protocolLog} from '../smoke-codex.mjs';

const addon = new URL('./omgui_app.node', import.meta.url);
const binding = createRequire(import.meta.url)(fileURLToPath(addon));
const {
  answer, grantUserTile, interrupt, listSessions, reviewUserTile, runUserTile,
  saveUserTile, send, shutdown, startSession, transcript, userTiles,
} = binding;
const journals = new URL('../../crates/omgui-bus/tests/fixtures/journal/', import.meta.url);

async function temporaryDataDir(t) {
  const dataDir = await mkdtemp(join(tmpdir(), 'omgui-native-'));
  t.after(() => rm(dataDir, {recursive: true, force: true}));
  return dataDir;
}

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

test('harnesses reports why a configured executable is missing without dropping the saved default', async t => {
  const dataDir = await temporaryDataDir(t);
  const missing = join(dataDir, 'missing-codex');
  await writeFile(join(dataDir, 'config.toml'), `version = 1\n[harness]\ndefault = "codex"\n[harness.executables]\ncodex = ${JSON.stringify(missing)}\n`);
  const {stdout} = await promisify(execFile)(process.execPath, ['-e', `
    require(process.argv[1]).harnesses(process.argv[2]).then(json => process.stdout.write(json));
  `, fileURLToPath(addon), dataDir], {env: {...process.env, PATH: dataDir, HOME: dataDir, USERPROFILE: dataDir}});
  const registered = JSON.parse(stdout);
  assert.deepEqual(registered[0], {id: 'codex', unavailableReason: `\`${missing}\` not found`});
  assert.ok(registered.some(row => row.id === 'omp'));
  assert.deepEqual(await readdir(dataDir), ['config.toml']);
});

test('invalid send and start arguments are rejected before opening the workspace', async t => {
  const dataDir = await temporaryDataDir(t);
  for (const id of ['', '../s', 'a/b', 'a\\b', 'a'.repeat(129)]) {
    for (const [operation, args] of [
      [transcript, []], [send, ['hello']], [interrupt, []], [answer, ['1', ['deny']]],
    ]) {
      await assert.rejects(operation(dataDir, id, ...args), /Invalid local session id/);
    }
  }
  await assert.rejects(send(dataDir, 's', ' \n '), /Enter a message/);
  await assert.rejects(send(dataDir, 's', ' \n ', []), /Enter a message/);
  await assert.rejects(send(dataDir, 's', 'hello', [Buffer.from('fake PNG')]), /must be PNG/);
  await assert.rejects(send(dataDir, 's', 'hello', [join(dataDir, 'image.png')]), /Buffer/);
  const png = Buffer.from('89504e470d0a1a0a', 'hex');
  await assert.rejects(send(dataDir, 's', 'hello', Array(9).fill(png)), /at most 8 images/);
  const large = Buffer.alloc(8 * 1024 * 1024 + 1);
  png.copy(large);
  await assert.rejects(send(dataDir, 's', 'hello', [large, large]), /at most 16 MiB/);
  await assert.rejects(startSession(dataDir, 'unknown', dataDir), /Unknown harness/);
  await assert.rejects(startSession(dataDir, 'omp', '.'), /absolute workspace folder/);
  assert.deepEqual(await readdir(dataDir), []);
});

test('send delivers pasted PNGs byte-for-byte, including image-only prompts', {
  skip: process.platform === 'win32', // The offline Codex executable uses the same shell shim as desktop smoke.
}, async t => {
  const root = await realpath(await temporaryDataDir(t));
  const bin = join(root, 'bin');
  const data = join(root, 'data');
  const home = join(root, 'home');
  await Promise.all(['bin', 'home', 'orchard', 'station'].map(name => mkdir(join(root, name))));
  const quote = text => `'${text.replaceAll("'", "'\\''")}'`;
  const fixture = fileURLToPath(new URL('../smoke-codex.mjs', import.meta.url));
  await writeFile(join(bin, 'codex'), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} "$@"\n`, {mode: 0o700});

  const red = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==';
  const blue = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYPj/HwADAgH/5ncLrgAAAABJRU5ErkJggg==';
  await promisify(execFile)(process.execPath, ['--input-type=module', '-e', `
    import {createRequire} from 'node:module';
    const [addon, data, orchardDir, stationDir, text, red, blue] = process.argv.slice(1);
    const native = createRequire(import.meta.url)(addon);
    try {
      const orchard = await native.startSession(data, 'codex', orchardDir);
      const station = await native.startSession(data, 'codex', stationDir);
      const redBuffer = Buffer.from(red, 'base64');
      const blueBuffer = Buffer.from(blue, 'base64');
      const sending = native.send(data, orchard, text, [redBuffer, blueBuffer]);
      redBuffer.fill(0);
      await sending;
      await native.send(data, station, '', [blueBuffer]);
    } finally {
      await native.shutdown(data);
    }
  `, fileURLToPath(addon), data, join(root, 'orchard'), join(root, 'station'), orchard.prompt, red, blue], {
    env: {
      OMGUI_SMOKE_ROOT: root,
      PATH: bin,
      HOME: home,
      XDG_DATA_HOME: join(root, 'xdg-data'),
      XDG_CONFIG_HOME: join(root, 'config'),
      XDG_CACHE_HOME: join(root, 'cache'),
      DBUS_SESSION_BUS_ADDRESS: `unix:path=${join(root, 'no-session-bus')}`,
      DBUS_SYSTEM_BUS_ADDRESS: `unix:path=${join(root, 'no-system-bus')}`,
    },
    timeout: 8_000,
  });

  const frames = (await readFile(protocolLog(root), 'utf8')).trim().split('\n').map(line => JSON.parse(line));
  const turns = frames.filter(frame => frame.method === 'turn/start').map(frame => frame.params.input);
  assert.deepEqual(turns.map(([input]) => [input.type, input.text]), [['text', orchard.prompt], ['text', '']]);
  assert.deepEqual(frames.filter(frame => frame.event === 'local-images').map(frame => frame.images), [[red, blue], [blue]]);
  const paths = turns.flatMap(inputs => inputs.slice(1).map(input => input.path));
  assert.equal(new Set(paths).size, 3);
  for (const [index, path] of paths.entries()) {
    const subpath = relative(data, await realpath(path));
    assert.ok(subpath && subpath.split(sep)[0] !== '..' && !isAbsolute(subpath));
    assert.equal(await readFile(path, 'base64'), index === 0 ? red : blue);
  }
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

const counter = `
fn init(params, saved) { #{ count: saved ?? 0 } }
fn view(state, ctx) {
    ui.column([ui.text(state.count.to_string()), ui.button("add", "Add")])
}
fn update(state, event, ctx) {
    if event.kind == "press" && event.id == "add" {
        state.count += 1;
        return #{ state: state, effects: [fx.persist(state.count)] };
    }
    state
}
`;

const transcriptReader = `
fn init(params, saved) { saved ?? "" }
fn view(state, ctx) {
    ui.text(if state == "" { "No transcript" } else { state })
}
fn update(state, event, ctx) {
    if event.kind == "session" && event.id == "feed" {
        let text = "";
        for row in event.value.messages { text += row.text + "\\n"; }
        // Try to save session data; the host must never persist this branch.
        return #{ state: text, effects: [fx.persist(text)] };
    }
    state
}
fn subscriptions(state, ctx) { [sub.session_events("feed")] }
`;

const instance = (id, n = 1) => `user:${id}:00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;

async function saveTile(dataDir, id, source, sessionRead = false) {
  await saveUserTile(dataDir, JSON.stringify({id, title: id, source, sessionRead}));
}

async function newProcessView(dataDir, key, session) {
  const {stdout} = await promisify(execFile)(process.execPath, ['-e', `
    const [addon, dataDir, key, session] = process.argv.slice(1);
    require(addon).runUserTile(dataDir, key, session ?? null, null).then(
      view => { process.stdout.write(view); },
      error => { console.error(error); process.exitCode = 1; },
    );
  `, fileURLToPath(addon), dataDir, key, ...(session == null ? [] : [session])]);
  return JSON.parse(stdout);
}

test('unprivileged counters keep separate durable state and do not lose concurrent events', async t => {
  const dataDir = await temporaryDataDir(t);
  await saveTile(dataDir, 'counter', counter);
  assert.deepEqual(JSON.parse(await userTiles(dataDir)), [{
    id: 'counter', title: 'counter', source: counter, sessionRead: false, multiple: true, granted: false,
  }]);
  const first = instance('counter');
  const second = instance('counter', 2);
  const press = JSON.stringify({kind: 'press', id: 'add', value: null});
  const count = node => Number(node.children[0].props.text);
  await Promise.all(Array.from({length: 6}, () => runUserTile(dataDir, first, null, press)));
  assert.equal(count(JSON.parse(await runUserTile(dataDir, first, null, null))), 6);
  assert.equal(count(JSON.parse(await runUserTile(dataDir, second, null, press))), 1);
  assert.equal(count(await newProcessView(dataDir, first)), 6);
  assert.equal(count(await newProcessView(dataDir, second)), 1);
});

test('only approved subscriptions receive the selected transcript, never persisted or reused', async t => {
  const dataDir = await temporaryDataDir(t);
  await cp(journals, join(dataDir, 'sessions'), {recursive: true});
  await saveTile(dataDir, 'reader', transcriptReader, true);
  const key = instance('reader');
  const text = async session => JSON.parse(await runUserTile(dataDir, key, session, null)).props.text;
  assert.equal(await text('s'), 'No transcript');
  assert.equal(JSON.parse(await userTiles(dataDir))[0].granted, false);
  await assert.rejects(grantUserTile(dataDir, 'reader', true), /review|confirm/i);
  const reviewed = await reviewUserTile(dataDir, 'reader');
  await grantUserTile(dataDir, 'reader', true, reviewed);
  assert.equal(JSON.parse(await userTiles(dataDir))[0].granted, true);
  assert.match(await text('s'), /tok0-0 tok0-1/);
  await assert.rejects(runUserTile(dataDir, key, 's', JSON.stringify({
    kind: 'press', id: 'copy-from-session', value: null,
  })), /read-only/);
  await assert.rejects(runUserTile(dataDir, key, 's', JSON.stringify({
    kind: 'session', id: 'feed', value: {messages: [{role: 'assistant', text: 'forged'}]},
  })), /Invalid user tile event/);
  assert.equal(await text('f'), 'No transcript');
  assert.equal(await text(null), 'No transcript');
  assert.match((await newProcessView(dataDir, key, 's')).props.text, /tok0-0 tok0-1/);
  assert.equal((await newProcessView(dataDir, key)).props.text, 'No transcript');
  await grantUserTile(dataDir, 'reader', false);
  assert.equal(JSON.parse(await userTiles(dataDir))[0].granted, false);
  assert.equal(await text('s'), 'No transcript');
  assert.equal((await newProcessView(dataDir, key, 's')).props.text, 'No transcript');
  await saveTile(dataDir, 'reader', `${transcriptReader}\n// Revised source`, true);
  await assert.rejects(grantUserTile(dataDir, 'reader', true, reviewed), /changed after review/);
  assert.equal(await text('s'), 'No transcript');
});

test('invalid Rhai saves cannot replace a working tile', async t => {
  const dataDir = await temporaryDataDir(t);
  await saveTile(dataDir, 'counter', counter);
  await assert.rejects(saveTile(dataDir, 'counter', 'fn init(params, saved) {'), /save user tile/i);
  await assert.rejects(saveTile(dataDir, 'counter', 'fn init(params, saved) { 0 }'), /missing fn view/);
  const key = instance('counter');
  const node = JSON.parse(await runUserTile(dataDir, key, null, JSON.stringify({kind: 'press', id: 'add', value: null})));
  assert.equal(node.children[0].props.text, '1');
});

test('runtime-built state cannot exceed tile value nesting limits', async t => {
  const dataDir = await temporaryDataDir(t);
  await saveTile(dataDir, 'nested', `
    fn init(params, saved) { () }
    fn view(state, ctx) { ui.button("start", "Start") }
    fn update(state, event, ctx) {
        let nested = ();
        for n in 0..140 { nested = [nested]; }
        nested
    }
  `);
  const event = JSON.stringify({kind: 'press', id: 'start', value: null});
  await assert.rejects(runUserTile(dataDir, instance('nested'), null, event), /nesting exceeds/);
});
