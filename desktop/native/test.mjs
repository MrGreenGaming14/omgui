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

const addon = fileURLToPath(new URL('./omgui_app.node', import.meta.url));
const execFileAsync = promisify(execFile);
const binding = createRequire(import.meta.url)(addon);
const {
  answer, grantUserTile, interrupt, jamSnapshot, listSessions, reviewUserTile, runUserTile,
  saveUserTile, send, sentImage, shutdown, startSession, transcript, userTilePreview, userTiles,
} = binding;
const journals = new URL('../../crates/omgui-bus/tests/fixtures/journal/', import.meta.url);
const redPng = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==';

function nativeHost(root, script, args, {path = dirname(process.execPath), codex = false} = {}) {
  return execFileAsync(process.execPath, ['--input-type=module', '-e', script, addon, ...args], {
    env: {
      ...(codex ? {OMGUI_SMOKE_ROOT: root} : {}),
      PATH: path,
      HOME: join(root, 'home'),
      XDG_DATA_HOME: join(root, 'xdg-data'),
      XDG_CONFIG_HOME: join(root, 'config'),
      XDG_CACHE_HOME: join(root, 'cache'),
      DBUS_SESSION_BUS_ADDRESS: `unix:path=${join(root, 'no-session-bus')}`,
      DBUS_SYSTEM_BUS_ADDRESS: `unix:path=${join(root, 'no-system-bus')}`,
    },
    timeout: 8_000,
  });
}

function writeCodexShim(path) {
  const quote = text => `'${text.replaceAll("'", "'\\''")}'`;
  const fixture = fileURLToPath(new URL('../smoke-codex.mjs', import.meta.url));
  return writeFile(path, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} "$@"\n`, {mode: 0o700});
}

async function codexFrames(root) {
  return (await readFile(protocolLog(root), 'utf8')).trim().split('\n').map(line => JSON.parse(line));
}

function scopedPath(root, file) {
  const path = relative(root, file);
  assert.ok(path && path.split(sep)[0] !== '..' && !isAbsolute(path), `${file} must stay inside ${root}`);
  return path;
}

async function temporaryDataDir(t) {
  const dataDir = await mkdtemp(join(tmpdir(), 'omgui-native-'));
  t.after(() => rm(dataDir, {recursive: true, force: true}));
  return dataDir;
}

test('history reads do not initialize a workspace and discover journals written later', async t => {
  const dataDir = join(await temporaryDataDir(t), 'data');
  const pending = listSessions(dataDir);
  assert.ok(pending instanceof Promise);
  const json = await pending;
  assert.equal(typeof json, 'string');
  assert.deepEqual(JSON.parse(json), []);
  await assert.rejects(transcript(dataDir, 's'), /doesn't exist/);
  await assert.rejects(readdir(dataDir), {code: 'ENOENT'});

  await mkdir(dataDir);
  await cp(journals, join(dataDir, 'sessions'), {recursive: true});
  assert.deepEqual(JSON.parse(await listSessions(dataDir)).map(row => row.id), ['s']);
  assert.ok(JSON.parse(await transcript(dataDir, 's')).messages.some(
    message => message.role === 'assistant' && message.text.length > 0,
  ));
});

test('Jam history returns an empty snapshot once without writing to disk', async t => {
  const dataDir = await temporaryDataDir(t);
  const snapshot = JSON.parse(await jamSnapshot(dataDir, 's', null, null, 0));
  assert.deepEqual(snapshot, {root: null, revision: '', channels: [], members: [], posts: [], runs: []});
  assert.equal(JSON.parse(await jamSnapshot(dataDir, 's', snapshot.revision, null, 0)), null);
  await assert.rejects(jamSnapshot(dataDir, 's', null, '../other-run', 0), /Invalid local session id/);
  assert.deepEqual(await readdir(dataDir), []);
});

test('harnesses reports a missing configured default on Windows', {skip: process.platform !== 'win32'}, async t => {
  const dataDir = await temporaryDataDir(t);
  const missing = join(dataDir, 'missing-codex');
  await writeFile(join(dataDir, 'config.toml'), `version = 1\n[harness]\ndefault = "codex"\n[harness.executables]\ncodex = ${JSON.stringify(missing)}\n`);
  const {stdout} = await execFileAsync(process.execPath, ['-e', `
    require(process.argv[1]).harnesses(process.argv[2]).then(json => process.stdout.write(json));
  `, addon, dataDir], {env: {...process.env, PATH: dataDir, HOME: dataDir, USERPROFILE: dataDir}, timeout: 8_000});
  const registered = JSON.parse(stdout);
  assert.deepEqual(registered[0], {id: 'codex', unavailableReason: `\`${missing}\` not found`});
  assert.ok(registered.some(row => row.id === 'omp'));
  assert.deepEqual(await readdir(dataDir), ['config.toml']);
});

test('harness retry honors executable edits and resets after the runtime is loaded', {
  skip: process.platform === 'win32', // Uses the offline Codex shell shim.
}, async t => {
  const root = await realpath(await temporaryDataDir(t));
  const bin = join(root, 'bin');
  const data = join(root, 'data');
  await Promise.all(['bin', 'data', 'home', 'orchard', 'station'].map(name => mkdir(join(root, name))));
  const override = join(root, 'codex-override');
  const missing = join(root, 'missing-configured-codex');
  const base = 'version = 1\n[harness]\ndefault = "codex"\n';
  const missingConfig = `${base}[harness.executables]\ncodex = ${JSON.stringify(missing)}\n`;
  await Promise.all([writeCodexShim(override), writeFile(join(data, 'config.toml'), missingConfig)]);

  await nativeHost(root, `
    import assert from 'node:assert/strict';
    import {readFile, readdir, rename, writeFile} from 'node:fs/promises';
    import {createRequire} from 'node:module';
    import {join} from 'node:path';
    const [addon, root, base, override, missing, missingConfig, prompt] = process.argv.slice(1);
    const native = createRequire(import.meta.url)(addon);
    const data = join(root, 'data');
    const config = join(data, 'config.toml');
    const harnesses = async () => JSON.parse(await native.harnesses(data));
    try {
      const rows = await harnesses();
      assert.deepEqual(rows[0], {id: 'codex', unavailableReason: '\\x60' + missing + '\\x60 not found'});
      assert.ok(rows.some(row => row.id === 'omp'));
      assert.deepEqual(await readdir(data), ['config.toml']);
      assert.equal(await readFile(config, 'utf8'), missingConfig);

      // Session controls load the app before we repair the executable.
      await native.sessionControls(data, null, 'codex', false);
      await writeFile(config, base + '[harness.executables]\\ncodex = ' + JSON.stringify(override) + '\\n');
      assert.equal((await harnesses())[0].unavailableReason, null);
      const first = await native.startSession(data, 'codex', join(root, 'orchard'));

      // Only PATH can find the executable now. The original binding must still work.
      await rename(override, join(root, 'bin', 'codex'));
      await writeFile(config, base);
      assert.equal((await harnesses())[0].unavailableReason, null);
      await native.startSession(data, 'codex', join(root, 'station'));
      assert.equal((await native.send(data, first, prompt)).state, 'accepted');
    } finally {
      await native.shutdown(data);
    }
  `, [root, base, override, missing, missingConfig, orchard.prompt], {path: bin, codex: true});
  const frames = await codexFrames(root);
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
  for (const [operation, args] of [
    [transcript, []], [send, ['hello']], [sentImage, ['a'.repeat(24) + '1']], [interrupt, []], [answer, ['1', ['deny']]],
  ]) {
    await assert.rejects(operation(dataDir, '../s', ...args), /Invalid local session id/);
  }
  for (const id of ['', 'a/b', 'a\\b', 'a'.repeat(129)]) {
    await assert.rejects(transcript(dataDir, id), /Invalid local session id/);
  }
  await assert.rejects(send(dataDir, 's', ' \n ', [], undefined, []), /Enter a message/);
  await assert.rejects(send(dataDir, 's', 'hello', undefined, 'other'), /delivery must be 'steer' or 'queue'/);
  await assert.rejects(send(dataDir, 's', 'hello', [Buffer.from('fake PNG')]), /must be PNG/);
  await assert.rejects(send(dataDir, 's', 'hello', [join(dataDir, 'image.png')]), /Buffer/);
  await assert.rejects(sentImage(dataDir, 's', '../image.png'), /Invalid sent image key/);
  const png = Buffer.from('89504e470d0a1a0a', 'hex');
  const file = {name: 'notes.txt', bytes: Buffer.from('notes')};
  const sendFiles = files => send(dataDir, 's', 'hello', undefined, undefined, files);
  await assert.rejects(sendFiles([{name: 'renamed.txt', bytes: png}]), /Send PNG attachments as images/);
  await assert.rejects(sendFiles([{...file, name: '../notes.txt'}]), /Attached file name/);
  await assert.rejects(sendFiles(Array(17).fill(file)), /at most 16 files/);
  await assert.rejects(send(dataDir, 's', 'hello', Array(9).fill(png)), /at most 8 images/);

  // Reuse one backing buffer at both limits. Only the small first item is
  // copied before the second pushes the total over its budget.
  const largeFile = Buffer.alloc(32 * 1024 * 1024);
  const largeImage = largeFile.subarray(16 * 1024 * 1024);
  png.copy(largeImage);
  await assert.rejects(send(dataDir, 's', 'hello', [png, largeImage]), /at most 16 MiB/);
  await assert.rejects(sendFiles([file, {name: 'big.bin', bytes: largeFile}]), /at most 32 MiB/);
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

  await nativeHost(root, `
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
  `, [data, root]);
});

test('sent PNGs are inspectable in order without a reply, including after restart', {
  skip: process.platform === 'win32', // The offline Codex executable uses the same shell shim as desktop smoke.
}, async t => {
  const root = await realpath(await temporaryDataDir(t));
  const bin = join(root, 'bin');
  const data = join(root, 'data');
  await Promise.all(['bin', 'home', 'orchard', 'station'].map(name => mkdir(join(root, name))));
  await writeCodexShim(join(bin, 'codex'));

  const blue = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYPj/HwADAgH/5ncLrgAAAABJRU5ErkJggg==';
  const {stdout} = await nativeHost(root, `
    import assert from 'node:assert/strict';
    import {createRequire} from 'node:module';
    import {join} from 'node:path';
    const [addon, data, root, text, red, blue] = process.argv.slice(1);
    const native = createRequire(import.meta.url)(addon);
    try {
      const orchard = await native.startSession(data, 'codex', join(root, 'orchard'));
      const station = await native.startSession(data, 'codex', join(root, 'station'));
      const redBuffer = Buffer.from(red, 'base64');
      const sending = native.send(data, orchard, text, [redBuffer]);
      redBuffer.fill(0);
      assert.equal((await sending).state, 'accepted');
      assert.equal((await native.send(data, station, '', [Buffer.from(blue, 'base64'), Buffer.from(red, 'base64')])).state, 'accepted');
      process.stdout.write(JSON.stringify([orchard, station]));
    } finally {
      await native.shutdown(data);
    }
  `, [data, root, orchard.prompt, redPng, blue], {path: bin, codex: true});

  const frames = await codexFrames(root);
  const turns = frames.filter(frame => frame.method === 'turn/start').map(frame => frame.params.input);
  assert.deepEqual(turns.map(([input]) => input.text), [orchard.prompt, '']);
  assert.deepEqual(frames.filter(frame => frame.event === 'local-images').map(frame => frame.images), [[redPng], [blue, redPng]]);

  const [orchardId, stationId] = JSON.parse(stdout);
  const [orchardDir, stationDir] = [orchardId, stationId].map(id => join(data, 'sessions', id));
  let orchardKey;
  for (const [session, dir, expectedText, originals] of [
    [orchardId, orchardDir, orchard.prompt, [redPng]], [stationId, stationDir, '', [blue, redPng]],
  ]) {
    const {messages} = JSON.parse(await transcript(data, session));
    assert.equal(messages.length, 1, 'No assistant reply or duplicate prompt should be needed');
    const [message] = messages;
    assert.deepEqual([message.role, message.text], ['user', expectedText]);
    assert.deepEqual(message.images.map(({label}) => label), originals.map((_, i) => `Image ${i + 1}`));
    if (session === orchardId) orchardKey = message.images[0].key;
    const journal = await readFile(join(dir, 'journal.loaj'));
    for (const [index, {key}] of message.images.entries()) {
      const bytes = await sentImage(data, session, key);
      assert.ok(Buffer.isBuffer(bytes));
      assert.equal(bytes.toString('base64'), originals[index]);
      assert.ok(!journal.includes(bytes) && !journal.includes(originals[index]), 'No image bytes in the journal');
    }
  }

  const [[, orchardImage], [, ...stationImages]] = turns;
  const original = orchardImage.path;
  const foreign = stationImages[0].path;
  const forged = join(stationDir, scopedPath(orchardDir, await realpath(original)));
  for (const {path} of stationImages) scopedPath(stationDir, await realpath(path));
  await mkdir(dirname(forged));
  await cp(original, forged);
  assert.equal((await sentImage(data, stationId, orchardKey)) ?? null, null, 'A matching file must also belong to this journal');

  await rm(original);
  await symlink(foreign, original);
  assert.equal((await sentImage(data, orchardId, orchardKey)) ?? null, null, 'Do not follow symlinks');
  await rm(original);
  await link(foreign, original);
  assert.equal((await sentImage(data, orchardId, orchardKey)) ?? null, null, 'Do not read hard links to another session');
  await rm(dirname(original), {recursive: true});
  await symlink(dirname(foreign), dirname(original), 'dir');
  assert.equal((await sentImage(data, orchardId, orchardKey)) ?? null, null, 'Do not follow a substituted parent directory');
  await rm(dirname(original));
  assert.equal((await sentImage(data, orchardId, orchardKey)) ?? null, null, 'Missing original is unavailable');
  const {messages} = JSON.parse(await transcript(data, orchardId));
  assert.equal(messages[0].images[0].key, orchardKey, 'Keep the historical marker');
});

test('a harness exit rejects pending messages and requires reconnect before sending', {
  skip: process.platform === 'win32', // Uses the offline Codex shell shim.
}, async t => {
  const root = await realpath(await temporaryDataDir(t));
  const data = join(root, 'data');
  const home = join(root, 'home');
  const bin = join(root, 'bin');
  await Promise.all([mkdir(data), mkdir(home), mkdir(bin), mkdir(join(root, 'station'))]);
  await writeCodexShim(join(bin, 'codex'));
  await Promise.all(['read-timetable', 'retry-provider'].map(name => writeFile(join(root, name), '')));
  const options = {path: bin, codex: true};

  const {stdout: session} = await nativeHost(root, `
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
      const queued = 'Check the late train next';
      const imageFollowUp = 'Check the map [Image #1]';
      const images = [Buffer.from(png, 'base64')];
      const queue = await native.send(data, id, queued, undefined, 'queue');
      const withImage = await native.send(data, id, imageFollowUp, images, 'queue');
      assert.equal(queue.state, 'queued');
      assert.equal(withImage.state, 'queued');
      const pending = await chat();
      assert.equal(pending.working, true);
      assert.deepEqual(pending.messages.filter(message => message.role === 'queued').map(message => message.text), [queued, imageFollowUp]);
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
      const rejected = await native.send(data, id, imageFollowUp, images, 'steer');
      assert.equal(rejected.state, 'rejected');
      assert.match(rejected.message, /reconnect.*exit status: 23/i);
      assert.deepEqual(await batches(), [], 'Do not stage attachments on a disconnected send');
      assert.ok(!(await requests()).some(frame => frame.method === 'thread/resume'));

      await native.reconnectSession(data, id);
      assert.equal((await chat()).disconnect, undefined);
      assert.equal((await native.send(data, id, imageFollowUp, images)).state, 'accepted');
      const sent = (await chat()).messages.filter(message => message.role === 'user');
      assert.deepEqual(sent.map(message => message.text), [opening, imageFollowUp]);
      assert.equal((await native.sentImage(data, id, sent[1].images[0].key)).toString('base64'), png);
      process.stdout.write(id);
    } finally {
      await native.shutdown(data);
    }
  `, [data, root, feedbackTurn, redPng], options);

  // A fresh runtime reads the same journal as history and may resume on send.
  await nativeHost(root, `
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
  `, [data, session, orchard.prompt], options);
  const frames = await codexFrames(root);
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
  await nativeHost(root, `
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
      assert.equal((await native.send(data, id, opening, undefined, 'queue')).state, 'accepted');
      const turn = await waitFor(async () => (await chat()).activeTurn);
      assert.match(turn, /^[1-9][0-9]*$/);
      const admitted = [
        await native.send(data, id, first, [Buffer.from(png, 'base64')], 'queue'),
        await native.send(data, id, second, undefined, 'queue'),
      ];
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
      assert.deepEqual(midTurn.messages.filter(message => message.role === 'queued').map(({id, text}) => [id, text]),
        [[admitted[0].rowId, first], [admitted[1].rowId, second]]);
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
  `, [data, root, redPng]);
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
    if event.kind == "submit" && event.id == "memo" {
        return #{ state: event.value, effects: [fx.persist(event.value)] };
    }
    state
}
fn subscriptions(state, ctx) { [sub.session_events("feed")] }
`;

const instance = (id, n = 1) => `user:${id}:00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;

async function saveTile(dataDir, id, source, sessionRead = false) {
  await saveUserTile(dataDir, JSON.stringify({id, title: id, source, sessionRead}));
}

async function newProcessViews(dataDir, requests) {
  const {stdout} = await execFileAsync(process.execPath, ['--input-type=module', '-e', `
    import {createRequire} from 'node:module';
    const [addon, dataDir, requests] = process.argv.slice(1);
    const native = createRequire(import.meta.url)(addon);
    const views = [];
    for (const [key, session] of JSON.parse(requests)) {
      views.push(JSON.parse(await native.runUserTile(dataDir, key, session ?? null, null)));
    }
    process.stdout.write(JSON.stringify(views));
  `, addon, dataDir, JSON.stringify(requests)], {timeout: 8_000});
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
  await Promise.all(Array.from({length: 3}, () => runUserTile(dataDir, first, null, press, definitionRevision)));
  assert.equal(count(JSON.parse(await runUserTile(dataDir, second, null, press))), 1);
  const views = await newProcessViews(dataDir, [[first], [second]]);
  assert.deepEqual(views.map(count), [3, 1]);
});

test('only approved subscriptions receive the selected transcript, never persisted or reused', async t => {
  const dataDir = await temporaryDataDir(t);
  await cp(journals, join(dataDir, 'sessions'), {recursive: true});
  await saveTile(dataDir, 'reader', transcriptReader, true);
  const key = instance('reader');
  const text = async session => JSON.parse(await runUserTile(dataDir, key, session, null)).props.text;
  assert.equal(await text('s'), 'No transcript');
  const saved = 'Private local memo';
  const submit = JSON.stringify({kind: 'submit', id: 'memo', value: saved});
  await runUserTile(dataDir, key, null, submit);
  await assert.rejects(grantUserTile(dataDir, 'reader', true), /review|confirm/i);
  const reviewed = await reviewUserTile(dataDir, 'reader');
  await grantUserTile(dataDir, 'reader', true, reviewed);
  assert.equal(JSON.parse(await userTiles(dataDir)).definitions[0].granted, true);
  assert.match(await text('s'), /tok0-0 tok0-1/);
  await assert.rejects(runUserTile(dataDir, key, 's', submit), /read-only/);
  await assert.rejects(runUserTile(dataDir, key, 's', JSON.stringify({
    kind: 'session', id: 'feed', value: {messages: [{role: 'assistant', text: 'forged'}]},
  })), /Invalid user tile event/);
  assert.equal(await text('f'), 'No transcript', 'an empty selected session has its own scoped view');
  assert.equal(await text(null), saved, 'leaving the session restores the local branch');
  const [selected, unselected] = await newProcessViews(dataDir, [[key, 's'], [key]]);
  assert.match(selected.props.text, /tok0-0 tok0-1/);
  assert.equal(unselected.props.text, saved);
  await grantUserTile(dataDir, 'reader', false);
  assert.equal(await text('s'), saved);
  await saveTile(dataDir, 'reader', `${transcriptReader}\n// Revised source`, true);
  await assert.rejects(grantUserTile(dataDir, 'reader', true, reviewed), /changed after review/);
  assert.equal(await text('s'), saved);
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
  await assert.rejects(saveTile(dataDir, 'counter', 'fn init(params, saved) { 0 }'), /missing fn view/);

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
  assert.equal(await text(definition.revision, press), '1');
  const reviewed = await reviewUserTile(dataDir, 'counter');

  await rm(script);
  const missing = await read(original.revision);
  assert.deepEqual(missing.definitions.map(({id, revision}) => [id, revision]), [[sibling.id, sibling.revision]]);
  assert.deepEqual(missing.unavailable, [{id: 'counter', title: 'Local tally', scriptPath: 'scripts/nested/counter.rhai'}]);
  await assert.rejects(text(definition.revision), /missing script for tile `counter`/i);
  await assert.rejects(grantUserTile(dataDir, 'counter', true, reviewed), /missing script for tile `counter`/i);

  await writeFile(script, counter);
  const restored = await read(missing.revision);
  assert.deepEqual(restored.unavailable, []);
  const available = restored.definitions.find(entry => entry.id === 'counter');
  assert.equal(available.granted, false);
  assert.equal(await text(available.revision), '1');

  await writeFile(profile, siblingOnly); // The script is still present; only the declaration was removed.
  const undeclared = await read(restored.revision);
  assert.deepEqual(undeclared.definitions.map(({id}) => id), [sibling.id]);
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
  await writeCodexShim(join(bin, 'codex'));
  const workspaceNotes = 'project file must not be overwritten';
  await writeFile(join(workspace, 'notes.txt'), workspaceNotes);

  const attachedFiles = [
    {name: 'notes.txt', bytes: Buffer.from('staged txt content')},
    {name: 'paper.pdf', bytes: Buffer.from('%PDF-1.7\n')},
  ];
  const {stdout: id} = await nativeHost(root, `
    import assert from 'node:assert/strict';
    import {createRequire} from 'node:module';
    import {readdir} from 'node:fs/promises';
    import {join} from 'node:path';
    const [addon, data, workspace, png, filesJson, opening] = process.argv.slice(1);
    const files = JSON.parse(filesJson).map(entry => ({name: entry.name, bytes: Buffer.from(entry.bytes, 'base64')}));
    const images = [Buffer.from(png, 'base64')];
    const native = createRequire(import.meta.url)(addon);
    const sessionDir = id => join(data, 'sessions', id);
    const batches = async id => (await readdir(sessionDir(id))).filter(name => /^(files|sent)-/.test(name)).sort();
    try {
      // Fixture session 's' belongs to 'node-key', not this local node.
      const nonlocal = await native.send(data, 's', 'Check remote', undefined, undefined, [files[0]]);
      assert.deepEqual(nonlocal, {state: 'rejected', message: 'File attachments are only supported in local sessions.'});
      assert.deepEqual(await batches('s'), []);

      const id = await native.startSession(data, 'codex', workspace);
      const chat = async () => JSON.parse(await native.transcript(data, id));
      const sending = native.send(data, id, '', images, undefined, files);
      files[0].bytes.fill(0);
      assert.equal((await sending).state, 'accepted');
      const kept = await batches(id);
      assert.deepEqual(kept.map(name => name.split('-')[0]), ['files', 'sent']);
      const {images: projectedImages, files: projectedFiles} = (await chat()).messages[0];
      assert.equal(projectedImages.length, 1);
      assert.deepEqual(projectedFiles.map(({name}) => name), files.map(({name}) => name));
      assert.ok(!projectedFiles.some(entry => 'path' in entry));

      const next = await native.send(data, id, opening);
      assert.equal((await (next.delivery ?? next)).state, 'accepted');
      const {activeTurn} = await chat();
      const rejected = await native.send(data, id, 'Should reject', images, 'steer', [files[1]], String(BigInt(activeTurn) + 1n));
      assert.equal(rejected.state, 'rejected');
      assert.match(rejected.message, /selected turn has already ended/);
      assert.deepEqual(await batches(id), kept, 'Remove both rejected attachment batches');

      const queued = await native.send(data, id, '', undefined, undefined, [files[1]]);
      assert.equal(queued.state, 'queued');
      assert.equal((await batches(id)).filter(name => !kept.includes(name)).length, 1);
      const row = (await chat()).messages.find(m => m.id === queued.rowId);
      assert.deepEqual([row.role, row.text, row.files[0].name], ['queued', '1 file attachment', files[1].name]);
      await native.withdrawQueuedMessage(data, id, queued.rowId);
      assert.equal((await queued.delivery).state, 'withdrawn');
      assert.deepEqual(await batches(id), kept, 'Withdraw only the queued files');

      await native.interrupt(data, id);
      process.stdout.write(id);
    } finally {
      await native.shutdown(data);
    }
  `, [data, workspace, redPng, JSON.stringify(attachedFiles.map(({name, bytes}) => ({name, bytes: bytes.toString('base64')}))),
    interruptTurn.prompt], {path: bin, codex: true});

  const turn = (await codexFrames(root)).find(frame => frame.method === 'turn/start');
  assert.deepEqual(turn.params.input.map(({type}) => type), ['text', 'localImage']);
  const modelText = turn.params.input[0].text;
  assert.match(modelText, /<app-context source="omgui">/);
  assert.ok(modelText.includes(attachedFiles[0].bytes.toString()));
  const references = modelText.split('\n').filter(line => line.startsWith('{')).map(line => JSON.parse(line));
  assert.deepEqual(references.map(({name, delivery}) => [name, delivery]), [
    ['notes.txt', 'inline + file reference'], ['paper.pdf', 'file reference'],
  ]);
  for (const [index, {path}] of references.entries()) {
    scopedPath(join(data, 'sessions', id), await realpath(path));
    assert.deepEqual(await readFile(path), attachedFiles[index].bytes);
  }
  assert.equal(await readFile(join(workspace, 'notes.txt'), 'utf8'), workspaceNotes);
});
