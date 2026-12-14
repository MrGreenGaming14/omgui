import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdir, mkdtemp, realpath, rename, rm, symlink, truncate, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';

// macOS reads project files in the sandboxed helper that build.mjs copies beside the addon.
if (process.platform === 'darwin') process.env.OMGUI_FILES_HELPER ??= join(dirname(fileURLToPath(import.meta.url)), 'omgui-files');
const {projectFiles, searchProjectFiles} = createRequire(import.meta.url)('./omgui_app.node');
const inspect = async (root, path = [], read = false) => JSON.parse(await projectFiles(root, path, read));
const search = async (root, query) => JSON.parse(await searchProjectFiles(root, query));
const supported = ['darwin', 'linux', 'win32'].includes(process.platform);

async function fixture(t) {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'omgui-files-')));
  t.after(() => rm(root, {recursive: true, force: true}));
  return root;
}

test('browse and search use the supplied root, not a previous preview or checkout', {skip: !supported}, async t => {
  const folder = await fixture(t);
  const first = join(folder, 'Harbor');
  const second = join(folder, 'Bay');
  const path = ['docs', 'departures.txt'];
  const byProject = [[first, '<b>Harbor</b> 🛶\r\n'], [second, 'Dock opens at 09:15.\n']];
  for (const [root, text] of byProject) {
    await mkdir(join(root, path[0]), {recursive: true});
    await writeFile(join(root, ...path), text);
  }
  await writeFile(join(first, 'docs', 'arrivals.txt'), 'Harbor only');
  assert.deepEqual(await inspect(first), {status: 'directory', entries: [{name: 'docs', kind: 'directory'}], truncated: false});
  for (const [root, text] of byProject) {
    assert.deepEqual(await inspect(root, path, true), {status: 'text', text});
  }
  assert.deepEqual(await search(first, 'DOCS/arr'), {status: 'complete', paths: ['docs/arrivals.txt']});
  assert.deepEqual(await search(second, 'DOCS/arr'), {status: 'complete', paths: []});
  await rename(second, join(folder, 'renamed'));
  assert.deepEqual(await inspect(second, path, true), {status: 'unavailable'});
  assert.deepEqual(await search(second, 'departures'), {status: 'unavailable'});
});

test('search reports an exhausted traversal budget but can scope the same root by path', {skip: !supported}, async t => {
  const root = await fixture(t);
  const assets = join(root, 'assets');
  const src = join(root, 'src');
  await Promise.all([mkdir(assets), mkdir(src)]);
  await writeFile(join(src, 'target.py'), '');
  await Promise.all(Array.from({length: 256}, (_, i) => mkdir(join(assets, `archive-${i}`))));
  const broad = await search(root, 'target');
  assert.deepEqual([broad.status, broad.limit], ['partial', 'traversal']);
  assert.deepEqual(await search(root, 'src/tar'), {status: 'complete', paths: ['src/target.py']});
});

test('native project file exports reject traversal arguments instead of returning lookup results', async t => {
  const root = await fixture(t);
  await assert.rejects(projectFiles(root, ['..', 'outside.txt'], true), /Invalid project file path/);
  await assert.rejects(searchProjectFiles(root, 'src/../outside.txt'), /Invalid project file search query/);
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
  assert.deepEqual(await inspect(root, ['docs', 'departures.txt'], true), {status: 'inaccessible'});
  assert.deepEqual((await inspect(root)).entries, [{name: 'parked', kind: 'directory'}]);
  assert.deepEqual(await search(root, 'departures'), {status: 'complete', paths: ['parked/departures.txt']});

  await rename(root, join(folder, 'renamed'));
  await symlink(outside, root, linkKind);
  assert.deepEqual(await inspect(root, ['departures.txt'], true), {status: 'unavailable'});
  assert.deepEqual(await search(root, 'departures'), {status: 'unavailable'});
});

test('preview distinguishes binary data from a file over the size limit', {skip: !supported}, async t => {
  const root = await fixture(t);
  const file = join(root, 'data.txt');
  await writeFile(file, Buffer.from([0x41, 0, 0x42]));
  assert.deepEqual(await inspect(root, ['data.txt'], true), {status: 'binary'});
  await truncate(file, 256 * 1024 + 1);
  assert.deepEqual(await inspect(root, ['data.txt'], true), {status: 'tooLarge'});
});

test('preview refuses direct file symlinks and does not wait on a FIFO without a writer', {
  skip: !['darwin', 'linux'].includes(process.platform),
  timeout: 2000,
}, async t => {
  const root = await fixture(t);
  await writeFile(join(root, 'regular.txt'), 'file');
  await symlink('regular.txt', join(root, 'linked.txt'));
  execFileSync('mkfifo', [join(root, 'pipe.txt')]);
  assert.deepEqual(await inspect(root, ['linked.txt'], true), {status: 'inaccessible'});
  assert.deepEqual(await inspect(root, ['pipe.txt'], true), {status: 'inaccessible'});
  assert.deepEqual(await search(root, '.txt'), {status: 'complete', paths: ['regular.txt']});
});
