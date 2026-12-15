import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {cp, link, mkdir, mkdtemp, readFile, readdir, realpath, rm, symlink, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {dirname, isAbsolute, join, relative, sep} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {promisify} from 'node:util';
import {feedbackTurn, interruptTurn, orchard, protocolLog} from '../smoke-codex.mjs';

const addon = new URL('./omgui_app.node', import.meta.url);
const binding = createRequire(import.meta.url)(fileURLToPath(addon));
const {
  answer, grantUserTile, interrupt, jamSnapshot, listSessions, reviewUserTile, runUserTile,
  saveUserTile, send, sentImage, shutdown, startSession, transcript, userTilePreview, userTiles,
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

test('Jam history returns an empty snapshot once and waits on its empty revision', async t => {
  const dataDir = await temporaryDataDir(t);
  const snapshot = JSON.parse(await jamSnapshot(dataDir, 's', null, null, 0));
  assert.deepEqual(snapshot, {root: null, revision: '', channels: [], members: [], posts: [], runs: []});
  assert.equal(JSON.parse(await jamSnapshot(dataDir, 's', snapshot.revision, null, 0)), null);
  const started = performance.now();
  assert.equal(JSON.parse(await jamSnapshot(dataDir, 's', snapshot.revision, null, 50)), null);
  assert.ok(performance.now() - started >= 40, 'history poll returned before its wait elapsed');
  await assert.rejects(jamSnapshot(dataDir, 's', null, '../other-run', 0), /Invalid local session id/);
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
    delegated: false,
    harness: 'omp',
    node: 'node-key',
    waiting: false,
    working: false,
    bound: false,
    updated: 1_700_000_000_000,
    seq: 40,
  }]);
  const chat = JSON.parse(await transcript(dataDir, 's'));
  assert.ok(chat.messages.some(message => message.role === 'assistant'
    && message.text === 'tok0-0 tok0-1 tok0-2 tok0-3 tok0-4 '));
  assert.equal(chat.working, false);
  assert.deepEqual(chat.decisions, []);
  assert.equal(chat.disconnect, undefined, 'Historical sessions were not disconnected by this runtime');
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

test('harnesses defers omp2 by default and probes it only when explicitly requested', async t => {
  const dataDir = await temporaryDataDir(t);
  const {stdout} = await promisify(execFile)(process.execPath, ['-e', `
    const native = require(process.argv[1]);
    Promise.all([
      native.harnesses(process.argv[2]),
      native.harnesses(process.argv[2], 'omp2'),
    ]).then(([all, selected]) => process.stdout.write(JSON.stringify({
      all: JSON.parse(all), selected: JSON.parse(selected),
    })));
  `, fileURLToPath(addon), dataDir], {env: {...process.env, PATH: dataDir, HOME: dataDir, USERPROFILE: dataDir}});
  const {all, selected} = JSON.parse(stdout);
  const omp2 = all.find(row => row.id === 'omp2');
  assert.ok(omp2, 'omp2 is registered in every build');
  assert.deepEqual(omp2, {id: 'omp2', deferred: true, unavailableReason: null});
  assert.equal(selected.length, 1);
  assert.equal(selected[0].id, 'omp2');
  assert.equal(selected[0].deferred, undefined);
  assert.match(selected[0].unavailableReason, /not found/);
  assert.deepEqual(await readdir(dataDir), []);
});

test('harness retry honors executable edits and resets after the runtime is loaded', {
  skip: process.platform === 'win32', // Uses the offline Codex shell shim.
}, async t => {
  const root = await realpath(await temporaryDataDir(t));
  const bin = join(root, 'bin');
  const data = join(root, 'data');
  const home = join(root, 'home');
  await Promise.all(['bin', 'data', 'home', 'orchard', 'station'].map(name => mkdir(join(root, name))));
  const quote = text => `'${text.replaceAll("'", "'\\''")}'`;
  const fixture = fileURLToPath(new URL('../smoke-codex.mjs', import.meta.url));
  const shim = `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} "$@"\n`;
  const override = join(root, 'codex-override');
  const missing = join(root, 'missing-configured-codex');
  const config = join(data, 'config.toml');
  // Keep a different, absent harness as the saved default across every reload.
  const base = 'version = 1\n[harness]\ndefault = "claude-code"\n';
  await Promise.all([
    writeFile(join(bin, 'codex'), shim, {mode: 0o700}),
    writeFile(override, shim, {mode: 0o700}),
    writeFile(config, `${base}[harness.executables]\ncodex = ${JSON.stringify(missing)}\n`),
  ]);

  await promisify(execFile)(process.execPath, ['--input-type=module', '-e', `
    import assert from 'node:assert/strict';
    import {readFile, rm, writeFile} from 'node:fs/promises';
    import {createRequire} from 'node:module';
    import {join} from 'node:path';
    const [addon, root, base, override, missing, prompt] = process.argv.slice(1);
    const native = createRequire(import.meta.url)(addon);
    const data = join(root, 'data');
    const config = join(data, 'config.toml');
    async function codex() {
      const rows = JSON.parse(await native.harnesses(data));
      assert.equal(rows[0].id, 'claude-code');
      assert.match(rows[0].unavailableReason, /not found/);
      return rows.find(row => row.id === 'codex').unavailableReason;
    }
    try {
      // Session controls load the app before we repair the executable.
      await native.sessionControls(data, null, 'codex', false);
      assert.equal(await codex(), '\\x60' + missing + '\\x60 not found');
      const edited = base + '[harness.executables]\\ncodex = ' + JSON.stringify(override) + '\\n';
      await writeFile(config, edited);
      assert.equal(await codex(), null);
      assert.equal(await readFile(config, 'utf8'), edited);
      const first = await native.startSession(data, 'codex', join(root, 'orchard'));

      // The existing session remains bound, but a new launch must now use PATH.
      await rm(override);
      await writeFile(config, base);
      assert.equal(await codex(), null);
      assert.equal(await readFile(config, 'utf8'), base);
      const second = await native.startSession(data, 'codex', join(root, 'station'));
      const sessions = JSON.parse(await native.listSessions(data));
      assert.ok(sessions.find(row => row.id === first)?.bound);
      assert.ok(sessions.find(row => row.id === second)?.bound);
      await native.send(data, first, prompt);
    } finally {
      await native.shutdown(data);
    }
  `, fileURLToPath(addon), root, base, override, missing, orchard.prompt], {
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
  assert.deepEqual(frames.filter(frame => frame.method === 'thread/start').map(frame => frame.params.cwd),
    [join(root, 'orchard'), join(root, 'station')]);
  assert.equal(frames.find(frame => frame.method === 'turn/start')?.params.input[0].text, orchard.prompt);
});

test('caption styling rejects a truncated native handle before calling Windows', {
  skip: process.platform !== 'win32',
}, () => {
  assert.throws(() => binding.themeWindowCaption(Buffer.alloc(1), null, null, null, true), /Invalid native window handle/);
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
  await assert.rejects(send(dataDir, 's', 'hello', undefined, undefined, [{name: 'renamed.txt', bytes: png}]), /Send PNG attachments as images/);
  await assert.rejects(send(dataDir, 's', 'hello', Array(9).fill(png)), /at most 8 images/);
  const large = Buffer.alloc(8 * 1024 * 1024 + 1);
  png.copy(large);
  await assert.rejects(send(dataDir, 's', 'hello', [large, large]), /at most 16 MiB/);
  await assert.rejects(send(dataDir, 's', ' \n ', undefined, undefined, []), /Enter a message/);
  for (const badName of ['../secret.txt', 'sub\\file.txt', 'CON.txt', 'notes.txt:ads', 'bad\nname.txt']) {
    await assert.rejects(send(dataDir, 's', 'hello', undefined, undefined, [{name: badName, bytes: Buffer.from('hi')}]), /Attached file name/);
  }
  await assert.rejects(
    send(dataDir, 's', 'hello', undefined, undefined, Array.from({length: 17}, (_, i) => ({name: `f${i}.txt`, bytes: Buffer.from('a')}))),
    /at most 16 files/,
  );
  await assert.rejects(
    send(dataDir, 's', 'hello', undefined, undefined, [{name: 'big.bin', bytes: Buffer.alloc(32 * 1024 * 1024 + 1)}]),
    /at most 32 MiB/,
  );
  await assert.rejects(startSession(dataDir, 'unknown', dataDir), /Unknown harness/);
  await assert.rejects(startSession(dataDir, 'omp', '.'), /absolute workspace folder/);
  assert.deepEqual(await readdir(dataDir), []);
});

test('failed native starts never publish a provisional recent session', {
  skip: process.platform === 'win32', // The OMP fixture uses an executable shebang.
}, async t => {
  const root = await realpath(await temporaryDataDir(t));
  const data = join(root, 'data');
  const home = join(root, 'home');
  const omp = join(root, 'omp');
  await Promise.all([mkdir(data), mkdir(home)]);
  await cp(journals, join(data, 'sessions'), {recursive: true});
  await writeFile(join(data, 'config.toml'), `version = 1\n[harness.executables]\nomp = ${JSON.stringify(omp)}\n`);
  await writeFile(omp, `#!/usr/bin/env node
const fs = require('node:fs');
if (!process.argv.includes('rpc-ui')) process.exit(0);
fs.writeFileSync('startup-entered', '');
setInterval(() => {
  if (fs.existsSync('startup-release')) {
    process.stderr.write('No default model selected\\n', () => process.exit(1));
  }
}, 10);
`, {mode: 0o700});

  await promisify(execFile)(process.execPath, ['--input-type=module', '-e', `
    import assert from 'node:assert/strict';
    import {access, readdir, writeFile} from 'node:fs/promises';
    import {createRequire} from 'node:module';
    import {join} from 'node:path';
    import {setTimeout as delay} from 'node:timers/promises';
    const [addon, data, root] = process.argv.slice(1);
    const native = createRequire(import.meta.url)(addon);
    const rows = async () => JSON.parse(await native.listSessions(data));
    const waitForStart = async () => {
      const end = performance.now() + 3000;
      do {
        try { await access(join(root, 'startup-entered')); return; }
        catch (error) { if (error.code !== 'ENOENT') throw error; }
        await delay(10);
      } while (performance.now() < end);
      assert.fail('OMP never entered RPC startup');
    };
    try {
      const saved = await rows();
      assert.deepEqual(saved.map(row => row.id), ['s']);
      const failed = assert.rejects(native.startSession(data, 'omp', root), /Could not start omp \\(ready\\): it exited/);
      try {
        await Promise.race([waitForStart(), failed.then(() => assert.fail('OMP exited before release'))]);
        assert.deepEqual(await rows(), saved);
      } finally {
        await writeFile(join(root, 'startup-release'), '');
        await failed;
      }
      assert.deepEqual(await rows(), saved);
      assert.deepEqual((await readdir(join(data, 'sessions'), {withFileTypes: true}))
        .filter(entry => entry.isDirectory()).map(entry => entry.name).sort(), ['f', 's']);
    } finally {
      await native.shutdown(data);
    }
  `, fileURLToPath(addon), data, root], {
    env: {
      PATH: dirname(process.execPath),
      HOME: home,
      XDG_DATA_HOME: join(root, 'xdg-data'),
      XDG_CONFIG_HOME: join(root, 'config'),
      XDG_CACHE_HOME: join(root, 'cache'),
      DBUS_SESSION_BUS_ADDRESS: `unix:path=${join(root, 'no-session-bus')}`,
      DBUS_SYSTEM_BUS_ADDRESS: `unix:path=${join(root, 'no-system-bus')}`,
    },
    timeout: 8_000,
  });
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
      const {activeTurn} = JSON.parse(await native.transcript(data, busy));
      const rejected = await native.send(data, busy, '', [Buffer.from(red, 'base64')], 'steer', undefined, String(BigInt(activeTurn) + 1n));
      assert.equal(rejected.state, 'rejected');
      assert.match(rejected.message, /selected turn has already ended/);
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

test('a harness exit rejects pending messages and requires reconnect before sending', {
  skip: process.platform === 'win32', // Uses the offline Codex shell shim.
}, async t => {
  const root = await realpath(await temporaryDataDir(t));
  const data = join(root, 'data');
  const home = join(root, 'home');
  const bin = join(root, 'bin');
  await Promise.all([mkdir(data), mkdir(home), mkdir(bin), mkdir(join(root, 'station'))]);
  const quote = text => `'${text.replaceAll("'", "'\\''")}'`;
  const fixture = fileURLToPath(new URL('../smoke-codex.mjs', import.meta.url));
  await writeFile(join(bin, 'codex'), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} "$@"\n`, {mode: 0o700});
  await Promise.all(['read-timetable', 'retry-provider'].map(name => writeFile(join(root, name), '')));
  const options = {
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
  };
  const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==';

  const {stdout: session} = await promisify(execFile)(process.execPath, ['--input-type=module', '-e', `
    import assert from 'node:assert/strict';
    import {readFile, readdir, writeFile} from 'node:fs/promises';
    import {createRequire} from 'node:module';
    import {join} from 'node:path';
    import {setTimeout as delay} from 'node:timers/promises';
    const [addon, data, root, opening, png] = process.argv.slice(1);
    const native = createRequire(import.meta.url)(addon);
    try {
      const id = await native.startSession(data, 'codex', join(root, 'station'));
      const chat = async () => JSON.parse(await native.transcript(data, id));
      assert.equal((await native.send(data, id, opening, undefined, 'queue')).state, 'accepted');
      assert.equal((await chat()).working, true);
      const queued = 'Check the late train next';
      const imageFollowUp = 'Check the map [Image #1]';
      const images = [Buffer.from(png, 'base64')];
      const queue = await native.send(data, id, queued, undefined, 'queue');
      const withImage = await native.send(data, id, imageFollowUp, images, 'queue');
      assert.equal(queue.state, 'queued');
      assert.equal(withImage.state, 'queued');
      assert.deepEqual((await chat()).messages.filter(message => message.role === 'queued').map(message => message.text), [queued, imageFollowUp]);
      await writeFile(join(root, 'exit-harness'), '');
      for (const {delivery} of [queue, withImage]) {
        const result = await delivery;
        assert.equal(result.state, 'rejected');
        assert.match(result.message, /closed|exit/i);
      }
      const notSent = /2 queued messages were not sent/;
      let view;
      for (let attempt = 0; attempt < 200; attempt++) {
        view = await chat();
        if (view.disconnect && view.messages.some(message => notSent.test(message.text))) break;
        await delay(10);
      }
      assert.match(view.disconnect, /exit status: 23/);
      assert.equal(view.working, false);
      assert.deepEqual(view.decisions, []);
      assert.ok(view.messages.some(message => message.role === 'system' && notSent.test(message.text)));
      const userTexts = view => view.messages.filter(message => message.role === 'user').map(message => message.text);
      assert.deepEqual(userTexts(view), [opening]);
      const batches = async () => (await readdir(join(data, 'sessions', id))).filter(name => name.startsWith('sent-'));
      assert.deepEqual(await batches(), [], 'Rejected attachments are no longer staged');
      assert.equal(JSON.parse(await native.listSessions(data)).find(row => row.id === id).bound, false);

      const requests = async () => (await readFile(join(root, 'codex.jsonl'), 'utf8')).trim().split('\\n').map(line => JSON.parse(line));
      for (const mode of ['steer', 'queue']) {
        const rejected = await native.send(data, id, imageFollowUp, images, mode);
        assert.equal(rejected.state, 'rejected');
        assert.match(rejected.message, /reconnect.*exit status: 23/i);
      }
      assert.deepEqual(await batches(), [], 'Do not stage attachments on a disconnected send');
      assert.equal((await requests()).filter(frame => frame.method === 'thread/resume').length, 0);
      assert.deepEqual(userTexts(await chat()), [opening]);

      await native.reconnectSession(data, id);
      assert.equal((await chat()).disconnect, undefined);
      assert.equal(JSON.parse(await native.listSessions(data)).find(row => row.id === id).bound, true);
      const reconnected = await requests();
      assert.equal(reconnected.filter(frame => frame.method === 'thread/resume').length, 1);
      assert.deepEqual(reconnected.filter(frame => frame.method === 'turn/start').map(frame => frame.params.input[0].text), [opening]);
      assert.deepEqual(userTexts(await chat()), [opening]);
      assert.equal((await native.send(data, id, imageFollowUp, images)).state, 'accepted');
      const sent = (await chat()).messages.filter(message => message.role === 'user');
      assert.deepEqual(sent.map(message => message.text), [opening, imageFollowUp]);
      assert.equal((await native.sentImage(data, id, sent[1].images[0].key)).toString('base64'), png);
      process.stdout.write(id);
    } finally {
      await native.shutdown(data);
    }
  `, fileURLToPath(addon), data, root, feedbackTurn, png], options);

  // A fresh runtime reads the same journal as history and may resume on send.
  await promisify(execFile)(process.execPath, ['--input-type=module', '-e', `
    import assert from 'node:assert/strict';
    import {createRequire} from 'node:module';
    const [addon, data, id, text] = process.argv.slice(1);
    const native = createRequire(import.meta.url)(addon);
    try {
      assert.equal(JSON.parse(await native.transcript(data, id)).disconnect, undefined);
      assert.equal(JSON.parse(await native.listSessions(data)).find(row => row.id === id).bound, false);
      assert.equal((await native.send(data, id, text)).state, 'accepted');
    } finally {
      await native.shutdown(data);
    }
  `, fileURLToPath(addon), data, session, orchard.prompt], options);
  const frames = (await readFile(protocolLog(root), 'utf8')).trim().split('\n').map(line => JSON.parse(line));
  assert.equal(frames.filter(frame => frame.method === 'thread/resume').length, 2);
  assert.deepEqual(frames.filter(frame => frame.method === 'turn/start').map(frame => frame.params.input[0].text),
    [feedbackTurn, 'Check the map [Image #1]', orchard.prompt]);
});

test('busy OMP steers with images before completion and drains queued follow-ups in FIFO order', {
  skip: process.platform === 'win32', // The offline OMP executable uses a POSIX shebang.
}, async t => {
  const root = await realpath(await temporaryDataDir(t));
  const data = join(root, 'data');
  const home = join(root, 'home');
  const omp = join(root, 'fake-omp');
  await Promise.all([mkdir(data), mkdir(home)]);
  await writeFile(join(data, 'config.toml'), `version = 1\n[harness.executables]\nomp = ${JSON.stringify(omp)}\n`);
  await writeFile(omp, `#!/usr/bin/env node
const assert = require('node:assert/strict');
const {appendFileSync, existsSync} = require('node:fs');
const {createInterface} = require('node:readline');
if (!process.argv.includes('rpc-ui')) {
  console.log('omp 19.0.0');
  process.exit(0);
}
const emit = event => console.log(JSON.stringify(event));
const answer = ({id, type}, data) => emit({type:'response', id, command:type, success:true, data});
const echo = message => emit({type:'message_start', message:{role:'user', content:message}});
const finish = id => emit({type:'prompt_result', id, status:'completed', agentInvoked:true});
let running;
emit({type:'ready', protocolVersion:1, supportedProtocolVersions:[1,2], maxFrameBytes:1048576});
createInterface({input:process.stdin, crlfDelay:Infinity}).on('line', line => {
  const frame = JSON.parse(line);
  switch (frame.type) {
    case 'negotiate_protocol':
      return answer(frame, {protocolVersion:2});
    case 'set_event_filter':
    case 'set_subagent_subscription':
    case 'set_ask_dialog':
    case 'set_host_tools':
      return answer(frame, {});
    case 'get_state':
      return answer(frame, {sessionId:'busy-native', isStreaming:!!running});
    case 'get_btw_history':
      return answer(frame, {records:[]});
    case 'live_stop':
      return answer(frame, null);
    case 'prompt': {
      const {id, message, images, streamingBehavior} = frame;
      if (message === '/rename') return answer(frame, {agentInvoked:false});
      if (running) {
        assert.equal(streamingBehavior, 'steer', 'No independent prompt may start before the active turn finishes');
        appendFileSync('omp-prompts.jsonl', JSON.stringify({message, images, streamingBehavior}) + '\\n');
        running.steers.push({id, message});
        return answer(frame, {agentInvoked:true});
      }
      appendFileSync('omp-prompts.jsonl', JSON.stringify({message, images, streamingBehavior}) + '\\n');
      assert.equal(streamingBehavior, undefined, 'Idle prompts must use ordinary delivery');
      answer(frame, {agentInvoked:true});
      emit({type:'agent_start'});
      echo(message);
      if (message === 'Open the active turn') {
        running = {id, steers: []};
        emit({type:'tool_execution_start', toolName:'read', toolCallId:'read', args:{path:'timetable.md'}});
        let applied = false;
        const check = setInterval(() => {
          if (!applied && existsSync('finish-tool')) {
            applied = true;
            emit({type:'tool_execution_end', toolName:'read', toolCallId:'read', result:{content:[{type:'text', text:'Timetable'}]}});
            for (const steer of running.steers) {
              echo(steer.message);
              finish(steer.id);
            }
          }
          if (!applied || !existsSync('finish-opening')) return;
          clearInterval(check);
          running = undefined;
          finish(id);
        }, 10);
        check.unref();
      } else finish(id);
      return;
    }
    default:
      assert.fail('Unexpected OMP request: ' + frame.type);
  }
});
`, {mode: 0o700});
  const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==';
  await promisify(execFile)(process.execPath, ['--input-type=module', '-e', `
    import assert from 'node:assert/strict';
    import {readFile, readdir, writeFile} from 'node:fs/promises';
    import {createRequire} from 'node:module';
    import {join} from 'node:path';
    import {setTimeout as delay} from 'node:timers/promises';
    const [addon, data, root, png] = process.argv.slice(1);
    const native = createRequire(import.meta.url)(addon);
    const opening = 'Open the active turn';
    const steering = 'Focus on the weekday timetable';
    const nextSteering = 'Second steer';
    const first = 'First queued followup';
    const second = 'Second queued followup';
    const frames = async () => (await readFile(join(root, 'omp-prompts.jsonl'), 'utf8')).trim().split('\\n').map(line => JSON.parse(line));
    const waitFor = async read => {
      for (let attempt = 0; attempt < 300; attempt++) {
        const value = await read();
        if (value) return value;
        await delay(10);
      }
      assert.fail('Timed out waiting for OMP delivery');
    };
    try {
      const id = await native.startSession(data, 'omp', root);
      const chat = async () => JSON.parse(await native.transcript(data, id));
      await assert.rejects(native.send(data, id, opening, undefined, 'other'), /delivery must be 'steer' or 'queue'/);
      assert.equal((await native.send(data, id, opening, undefined, 'queue')).state, 'accepted');
      await waitFor(async () => (await chat()).working);
      const admitted = [
        await native.send(data, id, first, [Buffer.from(png, 'base64')], 'queue'),
        await native.send(data, id, second, undefined, 'queue'),
      ];
      const turn = (await chat()).activeTurn;
      assert.match(turn, /^[1-9][0-9]*$/);
      const stale = await native.send(data, id, steering, undefined, 'steer', undefined, String(BigInt(turn) + 1n));
      assert.equal(stale.state, 'rejected', 'Steer must not target whichever turn happens to be running');
      const steered = [
        await native.send(data, id, steering, [Buffer.from(png, 'base64')], 'steer', undefined, turn),
        await native.send(data, id, nextSteering, undefined, 'steer', undefined, turn),
      ];
      assert.deepEqual(admitted.map(outcome => outcome.state), ['queued', 'queued']);
      assert.deepEqual(steered.map(outcome => outcome.state), ['accepted', 'accepted']);
      const expected = [steering, nextSteering, first, second];
      const stagedBatches = async () => (await readdir(join(data, 'sessions', id))).filter(name => name.startsWith('sent-')).sort();
      const keptBatches = await stagedBatches();
      const cancelled = await native.send(data, id, first, [Buffer.from(png, 'base64')], 'queue');
      assert.equal(cancelled.state, 'queued');
      assert.equal((await stagedBatches()).length, keptBatches.length + 1);
      const withDuplicate = (await chat()).messages.filter(message => message.role === 'queued');
      assert.deepEqual(withDuplicate.filter(message => message.text === first).map(message => message.id),
        [admitted[0].rowId, cancelled.rowId]);
      await assert.rejects(native.withdrawQueuedMessage(data, 'another-session', cancelled.rowId), /can no longer be withdrawn/);
      const withdrawals = await Promise.allSettled([
        native.withdrawQueuedMessage(data, id, cancelled.rowId),
        native.withdrawQueuedMessage(data, id, cancelled.rowId),
      ]);
      assert.equal(withdrawals.filter(result => result.status === 'fulfilled').length, 1);
      assert.match(withdrawals.find(result => result.status === 'rejected').reason.message, /can no longer be withdrawn/);
      assert.equal((await cancelled.delivery).state, 'withdrawn');
      assert.deepEqual(await stagedBatches(), keptBatches);
      const pending = (await chat()).messages;
      assert.deepEqual(pending.filter(message => message.role === 'queued').map(message => message.text), [first, second]);
      assert.deepEqual(pending.filter(message => message.role === 'queued').map(message => message.id),
        admitted.map(outcome => outcome.rowId));
      assert.deepEqual(pending.filter(message => message.role === 'user').map(message => message.text), [opening]);
      assert.deepEqual((await frames()).map(frame => [frame.message, frame.streamingBehavior]), [
        [opening, undefined], [steering, 'steer'], [nextSteering, 'steer'],
      ]);
      await writeFile(join(root, 'finish-tool'), '');
      const midTurn = await waitFor(async () => {
        const view = await chat();
        return view.working && view.messages.some(message => message.role === 'user' && message.text === nextSteering) && view;
      });
      assert.deepEqual(midTurn.messages.filter(message => message.role === 'user').map(message => message.text),
        [opening, steering, nextSteering]);
      assert.deepEqual(midTurn.messages.filter(message => message.role === 'queued').map(message => message.text),
        [first, second]);
      assert.deepEqual((await frames()).map(frame => frame.message), [opening, steering, nextSteering]);
      await writeFile(join(root, 'finish-opening'), '');
      const deliveries = await Promise.all(admitted.map(outcome => outcome.delivery));
      assert.deepEqual(deliveries.map(outcome => outcome.state), ['accepted', 'accepted']);
      await assert.rejects(native.withdrawQueuedMessage(data, id, admitted[0].rowId), /can no longer be withdrawn/);
      const messages = await waitFor(async () => {
        const {messages, working} = await chat();
        return !working && messages.some(message => message.role === 'user' && message.text === second) && messages;
      });
      assert.deepEqual(messages.filter(message => message.role === 'user').map(message => message.text), [opening, ...expected]);
      assert.ok(!messages.some(message => message.role === 'queued'));
      for (const text of [steering, first]) {
        const [{key}] = messages.find(message => message.text === text).images;
        assert.equal((await native.sentImage(data, id, key)).toString('base64'), png);
      }
      const submitted = await frames();
      assert.deepEqual(submitted.map(frame => frame.message), [opening, ...expected]);
      for (const index of [1, 3]) {
        assert.deepEqual(submitted[index].images, [{type:'image', data:png, mimeType:'image/png'}]);
      }
    } finally {
      await native.shutdown(data);
    }
  `, fileURLToPath(addon), data, root, png], {
    env: {
      PATH: dirname(process.execPath),
      HOME: home,
      XDG_DATA_HOME: join(root, 'xdg-data'),
      XDG_CONFIG_HOME: join(root, 'config'),
      XDG_CACHE_HOME: join(root, 'cache'),
      DBUS_SESSION_BUS_ADDRESS: `unix:path=${join(root, 'no-session-bus')}`,
      DBUS_SYSTEM_BUS_ADDRESS: `unix:path=${join(root, 'no-system-bus')}`,
    },
    timeout: 8_000,
  });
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
  const catalog = JSON.parse(await userTiles(dataDir));
  assert.equal(catalog.definitions.length, 1);
  const {revision: definitionRevision, ...definition} = catalog.definitions[0];
  assert.deepEqual(definition, {
    id: 'counter', title: 'counter', source: counter, sessionRead: false, multiple: true, granted: false,
  });
  const first = instance('counter');
  const second = instance('counter', 2);
  const press = JSON.stringify({kind: 'press', id: 'add', value: null});
  const count = node => Number(node.children[0].props.text);
  await Promise.all(Array.from({length: 6}, () => runUserTile(dataDir, first, null, press, definitionRevision)));
  assert.equal(count(JSON.parse(await runUserTile(dataDir, first, null, null, definitionRevision))), 6);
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
  assert.equal(JSON.parse(await userTiles(dataDir)).definitions[0].granted, false);
  await assert.rejects(grantUserTile(dataDir, 'reader', true), /review|confirm/i);
  const reviewed = await reviewUserTile(dataDir, 'reader');
  await grantUserTile(dataDir, 'reader', true, reviewed);
  assert.equal(JSON.parse(await userTiles(dataDir)).definitions[0].granted, true);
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
  assert.equal(JSON.parse(await userTiles(dataDir)).definitions[0].granted, false);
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

test('catalog and existing tile instance recover from external profile and script edits', async t => {
  const dataDir = await temporaryDataDir(t);
  await saveTile(dataDir, 'counter', counter);
  await saveTile(dataDir, 'reader', transcriptReader, true);
  const profileDir = join(dataDir, 'profiles', 'default');
  const scripts = join(profileDir, 'scripts', 'user-tiles');
  const script = join(scripts, (await readdir(scripts)).find(file => file.startsWith('counter-')));
  const profile = join(profileDir, 'profile.toml');
  const manifest = await readFile(profile, 'utf8');
  const key = instance('counter');
  const press = JSON.stringify({kind: 'press', id: 'add', value: null});
  const text = async (revision, event = null) => JSON.parse(await runUserTile(dataDir, key, null, event, revision)).children[0].props.text;
  const original = JSON.parse(await userTiles(dataDir));
  const unchanged = await userTiles(dataDir, original.revision);
  assert.equal(unchanged ?? null, null);
  assert.equal(await text(original.definitions[0].revision, press), '1');

  const edited = counter.replace('state.count.to_string()', '"Tally " + state.count.to_string()');
  await writeFile(script, edited);
  await writeFile(profile, manifest.replace('title = "counter"', 'title = "Live tally"'));
  const update = JSON.parse(await userTiles(dataDir, original.revision));
  assert.equal(update.definitions[0].title, 'Live tally');
  assert.equal(update.definitions[1].revision, original.definitions[1].revision);
  await assert.rejects(text(original.definitions[0].revision, press), /definition changed/i);
  assert.equal(await text(update.definitions[0].revision), 'Tally 1');

  await writeFile(script, 'fn view(state, ctx) {');
  const broken = JSON.parse(await userTiles(dataDir, update.revision));
  await assert.rejects(text(broken.definitions[0].revision), /compile user tile/i);
  await writeFile(profile, `${manifest}\n[[tiles`);
  const brokenProfile = JSON.parse(await userTiles(dataDir, broken.revision));
  assert.deepEqual(brokenProfile.definitions, []);
  assert.match(brokenProfile.notices[0], /could not read the active tile profile/i);
  await writeFile(script, edited);
  await writeFile(profile, manifest);
  const recovered = JSON.parse(await userTiles(dataDir, brokenProfile.revision));
  assert.equal(await text(recovered.definitions[0].revision), 'Tally 1');
  assert.equal(await text(recovered.definitions[0].revision, press), 'Tally 2');
});

test('a missing script retains its declaration and restores the same ungranted instance', async t => {
  const dataDir = await temporaryDataDir(t);
  const profileDir = join(dataDir, 'profiles', 'default');
  const scripts = join(profileDir, 'scripts', 'nested');
  const profile = join(profileDir, 'profile.toml');
  const script = join(scripts, 'counter.rhai');
  const siblingOnly = `
name = "Test profile"
[[tiles]]
id = "sibling"
api = 1
title = "Sibling"
file = "sibling.rhai"
`;
  await mkdir(scripts, {recursive: true});
  await writeFile(join(profileDir, 'scripts', 'sibling.rhai'), counter);
  await writeFile(script, counter);
  await writeFile(profile, `${siblingOnly}
[[tiles]]
id = "counter"
api = 1
title = "Local tally"
file = "nested/counter.rhai"
capabilities = ["session.read"]
`);

  const read = async known => JSON.parse(await userTiles(dataDir, known));
  const key = instance('counter');
  const press = JSON.stringify({kind: 'press', id: 'add', value: null});
  const text = async (revision, event = null) =>
    JSON.parse(await runUserTile(dataDir, key, null, event, revision)).children[0].props.text;
  const original = await read();
  const sibling = original.definitions.find(definition => definition.id === 'sibling');
  const definition = original.definitions.find(definition => definition.id === 'counter');
  assert.deepEqual(original.unavailable, []);
  assert.equal(await text(definition.revision, press), '1');
  const reviewed = await reviewUserTile(dataDir, 'counter');

  await rm(script);
  const missing = await read(original.revision);
  assert.deepEqual(missing.definitions, [sibling]);
  assert.deepEqual(missing.unavailable, [{id: 'counter', title: 'Local tally', scriptPath: 'scripts/nested/counter.rhai'}]);
  await assert.rejects(text(definition.revision), /missing script for tile `counter`/i);
  await assert.rejects(grantUserTile(dataDir, 'counter', true, reviewed), /missing script for tile `counter`/i);

  await writeFile(script, counter);
  const restored = await read(missing.revision);
  assert.deepEqual(restored.unavailable, []);
  assert.deepEqual(restored.definitions.find(entry => entry.id === 'counter'), definition);
  assert.equal(definition.granted, false);
  assert.equal(await text(definition.revision), '1');

  await writeFile(profile, siblingOnly); // The script is still present; only the declaration was removed.
  const undeclared = await read(restored.revision);
  assert.deepEqual(undeclared.definitions, [sibling]);
  assert.deepEqual(undeclared.unavailable, []);
  await assert.rejects(text(definition.revision), /no user tile `counter` in the active profile/i);
});

test('preview has no session access and a replaced script cannot inherit a grant', async t => {
  const dataDir = await temporaryDataDir(t);
  await cp(journals, join(dataDir, 'sessions'), {recursive: true});
  await saveTile(dataDir, 'reader', transcriptReader, true);
  const reviewed = await reviewUserTile(dataDir, 'reader');
  await grantUserTile(dataDir, 'reader', true, reviewed);
  const key = instance('reader');
  const run = async () => JSON.parse(await runUserTile(dataDir, key, 's', null)).props.text;
  assert.match(await run(), /tok0-0/);
  await saveTile(dataDir, 'other', counter); // An unrelated manifest edit must not revoke the reader's grant.

  const draft = transcriptReader.replace('"No transcript"', '"Preview only"');
  assert.equal(JSON.parse(await userTilePreview(draft, true)).props.text, 'Preview only');
  await assert.rejects(userTilePreview('fn view(state, ctx) {', true), /compile user tile preview/i);
  assert.match(await run(), /tok0-0/);

  const scripts = join(dataDir, 'profiles', 'default', 'scripts', 'user-tiles');
  const script = join(scripts, (await readdir(scripts)).find(file => file.startsWith('reader-')));
  await writeFile(script, draft);
  assert.equal(await run(), 'Preview only');
  await writeFile(script, transcriptReader);
  assert.equal(await run(), 'No transcript');
  assert.equal(JSON.parse(await userTiles(dataDir)).definitions[0].granted, false);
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

test('general file attachments stage privately, keep PNG attachments separate, project safely, and clean up on rejection or withdrawal', {
  skip: process.platform === 'win32', // Uses the offline Codex shell shim.
}, async t => {
  const root = await realpath(await temporaryDataDir(t));
  const bin = join(root, 'bin');
  const data = join(root, 'data');
  const home = join(root, 'home');
  const workspace = join(root, 'orchard');
  await Promise.all([mkdir(bin), mkdir(data), mkdir(home), mkdir(workspace)]);
  await cp(journals, join(data, 'sessions'), {recursive: true});
  const quote = text => `'${text.replaceAll("'", "'\\''")}'`;
  const fixture = fileURLToPath(new URL('../smoke-codex.mjs', import.meta.url));
  await writeFile(join(bin, 'codex'), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} "$@"\n`, {mode: 0o700});
  await writeFile(join(workspace, 'notes.txt'), 'project file must not be overwritten');

  const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==';
  const attachedFiles = [
    {name: 'notes.txt', bytes: Buffer.from('staged txt content')},
    {name: 'Makefile', bytes: Buffer.from('build:\n\techo ok\n')},
    {name: 'deck.ppt', bytes: Buffer.from([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0x00])},
    {name: 'slides.pptx', bytes: Buffer.from('PK\x03\x04pptx')},
    {name: 'spec.docx', bytes: Buffer.from('PK\x03\x04docx')},
    {name: 'budget.xlsx', bytes: Buffer.from('PK\x03\x04xlsx')},
    {name: 'legacy.xslx', bytes: Buffer.from('PK\x03\x04xslx')},
    {name: 'paper.pdf', bytes: Buffer.from('%PDF-1.7\n')},
  ];

  const {stdout} = await promisify(execFile)(process.execPath, ['--input-type=module', '-e', `
    import assert from 'node:assert/strict';
    import {createRequire} from 'node:module';
    import {readFile, readdir, writeFile} from 'node:fs/promises';
    import {join} from 'node:path';
    import {setTimeout as delay} from 'node:timers/promises';
    const [addon, data, root, workspace, png, filesJson] = process.argv.slice(1);
    const files = JSON.parse(filesJson).map(entry => ({name: entry.name, bytes: Buffer.from(entry.bytes)}));
    const native = createRequire(import.meta.url)(addon);
    try {
      // Fixture session 's' belongs to 'node-key', not this local node.
      const nonlocal = await native.send(data, 's', 'Check remote', undefined, undefined, [files[0]]);
      assert.deepEqual(nonlocal, {state: 'rejected', message: 'File attachments are only supported in local sessions.'});
      assert.deepEqual((await readdir(join(data, 'sessions', 's'))).filter(name => name.startsWith('files-')), []);

      const id = await native.startSession(data, 'codex', workspace);
      const accepted = await native.send(data, id, '', [Buffer.from(png, 'base64')], undefined, files);
      assert.equal(accepted.state, 'accepted');
      assert.equal(await readFile(join(workspace, 'notes.txt'), 'utf8'), 'project file must not be overwritten');

      const sessionDir = join(data, 'sessions', id);
      const fileBatches = (await readdir(sessionDir)).filter(name => name.startsWith('files-'));
      assert.equal(fileBatches.length, 1);
      const batchDir = join(sessionDir, fileBatches[0]);
      assert.equal(await readFile(join(batchDir, '1', 'notes.txt'), 'utf8'), 'staged txt content');
      assert.equal(await readFile(join(batchDir, '2', 'Makefile'), 'utf8'), 'build:\\n\\techo ok\\n');
      assert.deepEqual(await readFile(join(batchDir, '3', 'deck.ppt')), files[2].bytes);

      const view = JSON.parse(await native.transcript(data, id));
      assert.equal(view.messages[0].images.length, 1);
      assert.equal(view.messages[0].files.length, 8);
      assert.equal(view.messages[0].files[2].kind, 'Legacy PowerPoint (.ppt)');
      assert.equal(view.messages[0].files[6].kind, 'Excel spreadsheet (.xlsx)');
      assert.equal(view.messages[0].files.some(entry => 'path' in entry), false);

      // A steer targeting a different turn must reject and release only its own files.
      assert.equal((await native.send(data, id, ${JSON.stringify(interruptTurn.prompt)})).state, 'accepted');
      const {activeTurn} = JSON.parse(await native.transcript(data, id));
      const rejected = await native.send(data, id, 'Should reject', undefined, 'steer', [files[0]], String(BigInt(activeTurn) + 1n));
      assert.equal(rejected.state, 'rejected');
      assert.match(rejected.message, /selected turn has already ended/);
      assert.deepEqual((await readdir(sessionDir)).filter(name => name.startsWith('files-')), fileBatches);

      // Normal Send during a busy turn retains the file until the follow-up is withdrawn.
      const queued = await native.send(data, id, '', undefined, undefined, [files[2]]);
      assert.equal(queued.state, 'queued');
      const [queuedBatch] = (await readdir(sessionDir)).filter(name => name.startsWith('files-') && !fileBatches.includes(name));
      assert.deepEqual(await readFile(join(sessionDir, queuedBatch, '1', files[2].name)), files[2].bytes);
      const queuedView = JSON.parse(await native.transcript(data, id));
      assert.equal(queuedView.messages.find(m => m.role === 'queued').text, '1 file attachment');
      await native.withdrawQueuedMessage(data, id, queued.rowId);
      assert.equal((await queued.delivery).state, 'withdrawn');
      assert.deepEqual((await readdir(sessionDir)).filter(name => name.startsWith('files-')), fileBatches);

      await native.interrupt(data, id);
      process.stdout.write(JSON.stringify({id, batchDir}));
    } finally {
      await native.shutdown(data);
    }
  `, fileURLToPath(addon), data, root, workspace, png, JSON.stringify(attachedFiles.map(f => ({name: f.name, bytes: Array.from(f.bytes)})))], {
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

  const {batchDir} = JSON.parse(stdout);
  const frames = (await readFile(protocolLog(root), 'utf8')).trim().split('\n').map(line => JSON.parse(line));
  const turn = frames.find(frame => frame.method === 'turn/start');
  // Only the PNG image goes in Prompt.attachments (localImage); general files go in <app-context>.
  assert.equal(turn.params.input.length, 2);
  assert.equal(turn.params.input[1].type, 'localImage');
  const modelText = turn.params.input[0].text;
  assert.match(modelText, /<app-context source="omgui">/);
  assert.match(modelText, /staged txt content/);
  assert.match(modelText, /Legacy PowerPoint \(\.ppt\)/);
  assert.match(modelText, /Excel spreadsheet \(\.xlsx\)/);
  assert.ok(modelText.includes(join(batchDir, '3', 'deck.ppt')));
});
