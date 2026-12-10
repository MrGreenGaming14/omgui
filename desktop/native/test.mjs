import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {cp, link, mkdir, mkdtemp, readFile, readdir, realpath, rm, symlink, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {dirname, isAbsolute, join, relative, sep} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {promisify} from 'node:util';
import {interruptTurn, orchard, protocolLog} from '../smoke-codex.mjs';

const addon = new URL('./omgui_app.node', import.meta.url);
const binding = createRequire(import.meta.url)(fileURLToPath(addon));
const {
  answer, grantUserTile, interrupt, listSessions, reviewUserTile, runUserTile,
  saveUserTile, send, sentImage, shutdown, startSession, transcript, userTiles,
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
      [transcript, []], [send, ['hello']], [sentImage, ['a'.repeat(24) + '1']], [interrupt, []], [answer, ['1', ['deny']]],
    ]) {
      await assert.rejects(operation(dataDir, id, ...args), /Invalid local session id/);
    }
  }
  await assert.rejects(send(dataDir, 's', ' \n '), /Enter a message/);
  await assert.rejects(send(dataDir, 's', ' \n ', []), /Enter a message/);
  await assert.rejects(send(dataDir, 's', 'hello', [Buffer.from('fake PNG')]), /must be PNG/);
  await assert.rejects(send(dataDir, 's', 'hello', [join(dataDir, 'image.png')]), /Buffer/);
  await assert.rejects(sentImage(dataDir, 's', '../image.png'), /Invalid sent image key/);
  await assert.rejects(sentImage(dataDir, 's', join(dataDir, 'image.png')), /Invalid sent image key/);
  const png = Buffer.from('89504e470d0a1a0a', 'hex');
  await assert.rejects(send(dataDir, 's', 'hello', Array(9).fill(png)), /at most 8 images/);
  const large = Buffer.alloc(8 * 1024 * 1024 + 1);
  png.copy(large);
  await assert.rejects(send(dataDir, 's', 'hello', [large, large]), /at most 16 MiB/);
  await assert.rejects(startSession(dataDir, 'unknown', dataDir), /Unknown harness/);
  await assert.rejects(startSession(dataDir, 'omp', '.'), /absolute workspace folder/);
  assert.deepEqual(await readdir(dataDir), []);
});

test('sent PNGs are inspectable in order without a reply, including after restart', {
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
  const {stdout} = await promisify(execFile)(process.execPath, ['--input-type=module', '-e', `
    import assert from 'node:assert/strict';
    import {createRequire} from 'node:module';
    import {readdir} from 'node:fs/promises';
    import {join} from 'node:path';
    const [addon, data, orchardDir, stationDir, text, busyText, red, blue] = process.argv.slice(1);
    const native = createRequire(import.meta.url)(addon);
    try {
      const orchard = await native.startSession(data, 'codex', orchardDir);
      const station = await native.startSession(data, 'codex', stationDir);
      const redBuffer = Buffer.from(red, 'base64');
      const sending = native.send(data, orchard, text, [redBuffer]);
      redBuffer.fill(0);
      await sending;
      await native.send(data, station, '', [Buffer.from(blue, 'base64'), Buffer.from(red, 'base64')]);
      const orchardMessages = JSON.parse(await native.transcript(data, orchard)).messages;
      const stationMessages = JSON.parse(await native.transcript(data, station)).messages;
      for (const [session, messages, expectedText, expectedImages] of [
        [orchard, orchardMessages, text, [red]], [station, stationMessages, '', [blue, red]],
      ]) {
        assert.equal(messages.length, 1, 'No assistant reply or duplicate prompt should be needed');
        const [message] = messages;
        assert.deepEqual([message.role, message.text], ['user', expectedText]);
        assert.deepEqual(message.images.map(({label}) => label), expectedImages.map((_, i) => 'Image ' + (i + 1)));
        assert.deepEqual(await Promise.all(message.images.map(async ({key}) =>
          (await native.sentImage(data, session, key)).toString('base64')
        )), expectedImages);
      }
      const busy = await native.startSession(data, 'codex', stationDir);
      await native.send(data, busy, busyText);
      await assert.rejects(native.send(data, busy, '', [Buffer.from(red, 'base64')]), /turn is already running/);
      assert.deepEqual((await readdir(join(data, 'sessions', busy))).filter(name => name.startsWith('sent-')), [],
        'A definitively rejected prompt must not retain an unreferenced image');
      await native.interrupt(data, busy);
      process.stdout.write(JSON.stringify({orchard, station, orchardMessages, stationMessages}));
    } finally {
      await native.shutdown(data);
    }
  `, fileURLToPath(addon), data, join(root, 'orchard'), join(root, 'station'), orchard.prompt, interruptTurn.prompt, red, blue], {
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
  const turns = frames.filter(frame => frame.method === 'turn/start' && frame.params.input.length > 1).map(frame => frame.params.input);
  assert.deepEqual(turns.map(([input]) => [input.type, input.text]), [['text', orchard.prompt], ['text', '']]);
  assert.deepEqual(frames.filter(frame => frame.event === 'local-images').map(frame => frame.images), [[red], [blue, red]]);
  const {orchard: orchardId, station: stationId, orchardMessages, stationMessages} = JSON.parse(stdout);
  const expected = [
    [orchardId, orchardMessages, [red]], [stationId, stationMessages, [blue, red]],
  ];
  for (const [session, messages, originals] of expected) {
    assert.deepEqual(JSON.parse(await transcript(data, session)).messages, messages);
    const journal = await readFile(join(data, 'sessions', session, 'journal.loaj'));
    for (const [index, {key}] of messages[0].images.entries()) {
      const bytes = await sentImage(data, session, key);
      assert.equal(bytes.toString('base64'), originals[index]);
      assert.equal(journal.includes(bytes) || journal.includes(originals[index]), false, 'No image bytes in the journal');
    }
  }
  const orchardKey = orchardMessages[0].images[0].key;
  assert.equal((await sentImage(data, stationId, orchardKey)) ?? null, null);
  const paths = turns.flatMap(inputs => inputs.slice(1).map(input => input.path));
  assert.equal(new Set(paths).size, 3);
  for (const [index, path] of paths.entries()) {
    const subpath = relative(join(data, 'sessions', index === 0 ? orchardId : stationId), await realpath(path));
    assert.ok(subpath && subpath.split(sep)[0] !== '..' && !isAbsolute(subpath));
    assert.equal(await readFile(path, 'base64'), [red, blue, red][index]);
  }

  const unknownKey = (orchardKey[0] === 'x' ? 'y' : 'x') + orchardKey.slice(1);
  const unknownBatch = join(data, 'sessions', orchardId, `sent-${unknownKey.slice(0, -1)}`);
  await mkdir(unknownBatch);
  await writeFile(join(unknownBatch, '1.png'), Buffer.from(red, 'base64'));
  assert.equal((await sentImage(data, orchardId, unknownKey)) ?? null, null, 'A file must also be in the journal');

  await rm(paths[0]);
  await symlink(paths[1], paths[0]);
  assert.equal((await sentImage(data, orchardId, orchardKey)) ?? null, null, 'Do not follow symlinks');
  await rm(paths[0]);
  await link(paths[1], paths[0]);
  assert.equal((await sentImage(data, orchardId, orchardKey)) ?? null, null, 'Do not read hard links to another session');
  await rm(paths[0]);
  await rm(dirname(paths[0]), {recursive: true});
  await symlink(dirname(paths[1]), dirname(paths[0]), 'dir');
  assert.equal((await sentImage(data, orchardId, orchardKey)) ?? null, null, 'Do not follow a substituted parent directory');
  await rm(dirname(paths[0]));
  assert.equal((await sentImage(data, orchardId, orchardKey)) ?? null, null, 'Missing original is unavailable');
  assert.deepEqual(JSON.parse(await transcript(data, orchardId)).messages, orchardMessages, 'Keep the historical marker');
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
