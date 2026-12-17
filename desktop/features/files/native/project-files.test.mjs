import assert from 'node:assert/strict';
import {execFileSync, spawn} from 'node:child_process';
import {once} from 'node:events';
import {closeSync, constants, openSync, readSync} from 'node:fs';
import {mkdir, mkdtemp, realpath, rename, rm, symlink, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';

if (process.platform === 'darwin') process.env.OMGUI_FILES_HELPER ??= fileURLToPath(new URL('../../../native/omgui-files', import.meta.url));
const {projectFiles, searchProjectFiles} = createRequire(import.meta.url)('../../../native/omgui_app.node');
const inspect = async (root, path = [], read = false) => JSON.parse(await projectFiles(root, path, read));
const search = async (root, query) => JSON.parse(await searchProjectFiles(root, query));
const supported = ['darwin', 'linux', 'win32'].includes(process.platform);
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));

async function fixture(t) {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'omgui-files-')));
  t.after(() => rm(root, {recursive: true, force: true}));
  return root;
}

test('browse nested project files and switch roots without carrying over a previous preview', {skip: !supported}, async t => {
  const folder = await fixture(t);
  const first = join(folder, 'Harbor');
  const second = join(folder, 'Bay');
  const byProject = [[first, 'Dock opens at 07:30.\n'], [second, 'Dock opens at 09:15.\r\n']];
  for (const [root, text] of byProject) {
    await mkdir(join(root, 'docs'), {recursive: true});
    await writeFile(join(root, 'docs', 'departures.txt'), text);
  }
  for (const [root, text] of byProject) {
    assert.deepEqual(await inspect(root), {status: 'directory', entries: [{name: 'docs', kind: 'directory'}], truncated: false});
    const path = ['docs'];
    assert.deepEqual(await inspect(root, path), {
      status: 'directory', entries: [{name: 'departures.txt', kind: 'file'}], truncated: false,
    });
    assert.deepEqual(await inspect(root, [...path, 'departures.txt'], true), {status: 'text', text});
  }
  await rename(second, join(folder, 'renamed'));
  assert.deepEqual(await inspect(second), {status: 'unavailable'});
  assert.deepEqual(await inspect(second, ['docs', 'departures.txt'], true), {status: 'unavailable'});
});

test('search ranks nested files by basename and relative path without browsing or reading content', {skip: !supported}, async t => {
  const root = await fixture(t);
  await mkdir(join(root, 'src'));
  await mkdir(join(root, 'tests'));
  await writeFile(join(root, 'tests', 'test_calc.py'), '');
  await writeFile(join(root, 'src', 'calc.py'), Buffer.from([0, 0xff]));
  await writeFile(join(root, 'README'), 'calc.py');
  assert.deepEqual(await search(root, 'CALC.PY'), {status: 'complete', paths: ['src/calc.py', 'tests/test_calc.py']});
  assert.deepEqual(await search(root, 'src/cal'), {status: 'complete', paths: ['src/calc.py']});
  assert.deepEqual(await search(root, ''), {status: 'complete', paths: ['README', 'src/calc.py', 'tests/test_calc.py']});
  assert.deepEqual(await search(join(root, 'missing'), 'calc'), {status: 'unavailable'});
});

test('search ranks before applying its explicit result limit', {skip: !supported}, async t => {
  const root = await fixture(t);
  const files = Array.from({length: 65}, (_, i) => `a-${String(i).padStart(2, '0')}-calc.py`);
  await Promise.all([...files, 'calc.py'].map(name => writeFile(join(root, name), '')));
  assert.deepEqual(await search(root, 'calc.py'), {status: 'partial', limit: 'results', paths: ['calc.py', ...files.slice(0, 63)]});
});

test('dependency folders cannot starve nested source files, and a qualified query bypasses unrelated subtrees', {skip: !supported}, async t => {
  const root = await fixture(t);
  const source = join(root, 'src', 'a', 'b');
  const ignored = join(root, 'node_modules');
  await Promise.all([mkdir(source, {recursive: true}), mkdir(ignored)]);
  await Promise.all(Array.from({length: 260}, (_, i) => mkdir(join(ignored, `package-${i}`))));
  await writeFile(join(ignored, 'target.py'), '');
  await writeFile(join(source, 'target.py'), '');
  assert.deepEqual(await search(root, 'target'), {status: 'complete', paths: ['src/a/b/target.py']});

  const unrelated = join(root, 'assets');
  await mkdir(unrelated);
  await Promise.all(Array.from({length: 260}, (_, i) => mkdir(join(unrelated, `archive-${i}`))));
  assert.equal((await search(root, 'target')).limit, 'traversal');
  assert.deepEqual(await search(root, 'SRC/a/b/tAr'), {status: 'complete', paths: ['src/a/b/target.py']});
});

test('project names cannot smuggle traversals, absolute paths or stream names to native lookup', async t => {
  const root = await fixture(t);
  for (const path of [[], ['..', 'outside.txt'], ['.'], ['../outside.txt'], ['..\\outside.txt'],
    ['C:', 'outside.txt'], ['/outside.txt'], ['\\\\host\\share'], ['file:stream'], ['a\0b'], ['a'.repeat(256)]]) {
    await assert.rejects(projectFiles(root, path, true), /Invalid project file path/);
  }
  for (const query of ['../outside.txt', 'src/../outside.txt', '/outside.txt', '..\\outside.txt',
    'C:/outside.txt', 'name\0.txt', 'ü'.repeat(513)]) {
    await assert.rejects(searchProjectFiles(root, query), /Invalid project file search query/);
  }
});

test('a directory or root replaced with a link cannot expose an outside file', {skip: !supported}, async t => {
  const folder = await fixture(t);
  const root = join(folder, 'project');
  const docs = join(root, 'docs');
  const outside = join(folder, 'outside');
  await mkdir(docs, {recursive: true});
  await mkdir(outside);
  await writeFile(join(docs, 'departures.txt'), 'Project text');
  await writeFile(join(outside, 'departures.txt'), 'Outside secret');
  assert.equal((await inspect(root, ['docs'])).status, 'directory');

  await rename(docs, join(root, 'parked'));
  const linkKind = process.platform === 'win32' ? 'junction' : 'dir';
  await symlink(outside, docs, linkKind);
  assert.deepEqual(await inspect(root, ['docs']), {status: 'inaccessible'});
  assert.deepEqual(await inspect(root, ['docs', 'departures.txt'], true), {status: 'inaccessible'});
  const listing = await inspect(root);
  assert.deepEqual(listing.entries, [{name: 'parked', kind: 'directory'}]);
  assert.deepEqual(await search(root, 'departures'), {status: 'complete', paths: ['parked/departures.txt']});

  await rename(root, join(folder, 'renamed'));
  await symlink(outside, root, linkKind);
  assert.deepEqual(await inspect(root, ['departures.txt'], true), {status: 'unavailable'});
  assert.deepEqual(await search(root, 'departures'), {status: 'unavailable'});
});

test('preview returns literal UTF-8 and refuses binary and oversized contents', {skip: !supported}, async t => {
  const root = await fixture(t);
  const text = '<script>throw 0;</script> 🛶\r\n';
  await writeFile(join(root, 'file.html'), text);
  await writeFile(join(root, 'invalid.txt'), Buffer.from([0xff, 0xfe]));
  await writeFile(join(root, 'control.txt'), Buffer.from([0x41, 0, 0x42]));
  await writeFile(join(root, 'big.txt'), Buffer.alloc(1024 * 1024, 0x41));
  assert.deepEqual(await inspect(root, ['file.html'], true), {status: 'text', text});
  assert.deepEqual(await inspect(root, ['invalid.txt'], true), {status: 'binary'});
  assert.deepEqual(await inspect(root, ['control.txt'], true), {status: 'binary'});
  assert.deepEqual(await inspect(root, ['big.txt'], true), {status: 'tooLarge'});
});

test('FIFOs and direct file symlinks are refused without opening their data', {skip: !['darwin', 'linux'].includes(process.platform), timeout: 2000}, async t => {
  const root = await fixture(t);
  const pipe = join(root, 'pipe.txt');
  await writeFile(join(root, 'regular.txt'), 'file');
  await symlink('regular.txt', join(root, 'linked.txt'));
  execFileSync('mkfifo', [pipe]);
  const script = "const fs = require('node:fs'); fs.writeSync(1, 'ready'); fs.writeSync(fs.openSync(process.argv[1], 'w'), 'x');";
  const writer = spawn(process.execPath, ['-e', script, pipe], {stdio: ['ignore', 'pipe', 'ignore']});
  const exited = once(writer, 'close');
  t.after(async () => {
    writer.kill();
    await exited;
  });
  await once(writer.stdout, 'data');
  await pause(50);
  const listing = await inspect(root);
  assert.deepEqual(listing.entries, [{name: 'regular.txt', kind: 'file'}]);
  assert.deepEqual(await inspect(root, ['linked.txt'], true), {status: 'inaccessible'});
  assert.deepEqual(await inspect(root, ['pipe.txt'], true), {status: 'inaccessible'});
  assert.deepEqual(await search(root, '.txt'), {status: 'complete', paths: ['regular.txt']});
  await pause(50);
  const reader = openSync(pipe, constants.O_RDONLY | constants.O_NONBLOCK);
  try {
    await exited;
    const byte = Buffer.alloc(1);
    assert.equal(readSync(reader, byte), 1, 'a lookup released the blocked writer');
    assert.equal(byte.toString(), 'x');
  } finally {
    closeSync(reader);
  }
});

test('a missing, relative, failing or silent Files helper leaves the project unavailable instead of reading it unconfined', {
  skip: process.platform !== 'darwin' && 'only macOS reads project files through the helper',
}, async t => {
  const root = await fixture(t);
  await writeFile(join(root, 'notes.txt'), 'Readable without confinement.\n');
  const addon = fileURLToPath(new URL('../../../native/omgui_app.node', import.meta.url));
  const probe = `const {projectFiles, searchProjectFiles} = require(process.argv[1]);
const root = process.argv[2];
Promise.all([projectFiles(root, [], false), projectFiles(root, ['notes.txt'], true), searchProjectFiles(root, 'notes')])
  .then(replies => process.stdout.write(JSON.stringify(replies.map(reply => JSON.parse(reply)))));`;
  const replies = env => JSON.parse(execFileSync(process.execPath, ['-e', probe, addon, root], {env, encoding: 'utf8', timeout: 10_000}));
  for (const helper of [join(root, 'missing-omgui-files'), 'omgui-files', '/usr/bin/false', '/usr/bin/true']) {
    assert.deepEqual(replies({...process.env, OMGUI_FILES_HELPER: helper}), Array(3).fill({status: 'unavailable'}), helper);
  }
  assert.deepEqual(replies(process.env)[1], {status: 'text', text: 'Readable without confinement.\n'});
});
