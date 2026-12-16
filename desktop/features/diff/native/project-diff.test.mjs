import {execFileSync} from 'node:child_process';
import {lstat, mkdir, mkdtemp, readFile, readdir, rename, rm, symlink, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import assert from 'node:assert/strict';
import {test} from 'node:test';
import {tsImport} from 'tsx/esm/api';

export const platforms = ['linux', 'win32'];
export const verificationInputs = ['desktop/tsconfig.json', 'tooling/tsconfig.json'];

const {readProjectDiff: loadDiff} = await tsImport('../host/projectDiff.ts', import.meta.url);

const isLinux = process.platform === 'linux';
const supported = isLinux || process.platform === 'win32';
const noBackend = !supported && 'the Git diff snapshot has a Linux and a Windows backend only';
const native = supported ? createRequire(import.meta.url)('../../../native/omgui_app.node') : null;
const directoryLink = isLinux ? 'dir' : 'junction';
const readProjectDiff = root => loadDiff(root, native);

async function fixture(t) {
  const root = await mkdtemp(join(tmpdir(), 'omgui-project-diff-test-'));
  t.after(() => rm(root, {force: true, recursive: true}));
  const project = join(root, 'project with spaces');
  await mkdir(project);
  return {root, project};
}

function git(cwd, ...args) {
  return execFileSync('git', args, {
    cwd, stdio: ['ignore', 'pipe', 'pipe'], encoding: 'utf8', env: {
      PATH: process.env.PATH, SystemRoot: process.env.SystemRoot,
      HOME: cwd, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: join(cwd, '.no-git-config'),
      GIT_AUTHOR_NAME: 'Diff Test', GIT_AUTHOR_EMAIL: 'diff@example.test',
      GIT_COMMITTER_NAME: 'Diff Test', GIT_COMMITTER_EMAIL: 'diff@example.test',
    },
  });
}

async function tracked(project, name = 'schedule.txt') {
  git(project, 'init', '-q');
  await writeFile(join(project, name), 'Dock at 07:30\n');
  git(project, 'add', '--', name);
  git(project, 'commit', '-qm', 'Schedule');
}

test('compares HEAD, index and working files separately without changing the checkout', {skip: noBackend}, async t => {
  const {project} = await fixture(t);
  const name = 'dock schedule.txt';
  await tracked(project, name);
  assert.deepEqual(await readProjectDiff(project), {status: 'clean'});
  await writeFile(join(project, name), 'Dock at 08:15\n');
  git(project, 'add', '--', name);
  await writeFile(join(project, name), 'Dock at 09:00\n');
  await writeFile(join(project, 'new file.txt'), 'untracked\n');
  const snapshot = async () => Promise.all((await readdir(project, {recursive: true, withFileTypes: true}))
    .filter(item => item.isFile()).map(async item => {
      const path = join(item.parentPath, item.name);
      return [path, await readFile(path), (await lstat(path)).mtimeMs];
    }));
  const before = await snapshot();
  const result = await readProjectDiff(project);
  assert.deepEqual(await snapshot(), before);
  assert.equal(result.status, 'changed');
  assert.deepEqual(result.staged.files, [{path: name, added: 1, removed: 1}]);
  assert.deepEqual(result.unstaged.files, result.staged.files);
  assert.match(result.staged.patch, /-Dock at 07:30\n\+Dock at 08:15\n/);
  assert.match(result.unstaged.patch, /-Dock at 08:15\n\+Dock at 09:00\n/);
  assert.deepEqual(result.untracked, ['new file.txt']);
});

test('reports rename paths, binary status and a recreated untracked path independently', {skip: noBackend}, async t => {
  const {project} = await fixture(t);
  const previousPath = isLinux ? 'original\tname\n.txt' : 'original name.txt';
  const path = 'new name.txt';
  await tracked(project, previousPath);
  git(project, 'mv', previousPath, path);
  await writeFile(join(project, previousPath), 'recreated\n');
  await writeFile(join(project, 'cargo.bin'), Buffer.from([0, 1]));
  git(project, 'add', 'cargo.bin');
  await writeFile(join(project, 'cargo.bin'), Buffer.from([0, 2]));
  const {staged, unstaged, untracked} = await readProjectDiff(project);
  const binary = {path: 'cargo.bin', added: null, removed: null};
  assert.deepEqual(staged.files, [binary, {previousPath, path, added: 0, removed: 0}]);
  assert.deepEqual(unstaged.files, [binary]);
  assert.deepEqual(untracked, [previousPath]);
  for (const group of [staged, unstaged]) {
    assert.match(group.patch, /Binary files .* differ/);
    assert.doesNotMatch(group.patch, /^@@/m);
  }
});

test('intent-to-add is unstaged and staged Git pointers need no nested checkout', {skip: noBackend}, async t => {
  const {project} = await fixture(t);
  await tracked(project);
  await writeFile(join(project, 'intent.txt'), 'pending\n');
  git(project, 'add', '-N', 'intent.txt');
  const commit = git(project, 'rev-parse', 'HEAD').trim();
  git(project, 'update-index', '--add', '--cacheinfo', `160000,${commit},nested`);
  const {staged, unstaged, untracked} = await readProjectDiff(project);
  assert.deepEqual(staged.files.map(file => file.path), ['nested']);
  assert.match(staged.patch, /Subproject commit/);
  assert.deepEqual(unstaged.files, [{path: 'intent.txt', added: 1, removed: 0}]);
  assert.match(unstaged.patch, /new file mode/);
  assert.deepEqual(untracked, []);
});

test('case-insensitive checkout matches the tracked name after a casing change', {skip: noBackend || (process.platform !== 'win32' && 'case-insensitive checkouts are exercised on Windows')}, async t => {
  const {project} = await fixture(t);
  await tracked(project);
  git(project, 'config', 'core.ignorecase', 'true');
  await rename(join(project, 'schedule.txt'), join(project, 'Schedule.txt'));
  assert.deepEqual(await readProjectDiff(project), {status: 'clean'});
});

test('unborn and untracked files do not require a HEAD commit', {skip: noBackend}, async t => {
  const {project} = await fixture(t);
  git(project, 'init', '-q');
  await writeFile(join(project, 'schedule.txt'), 'Dock at 08:15\n');
  const empty = {files: [], patch: ''};
  const result = {status: 'changed', staged: empty, unstaged: empty, untracked: ['schedule.txt']};
  assert.deepEqual(await readProjectDiff(project), result);
  const hidden = isLinux ? ':hidden' : 'hidden';
  await writeFile(join(project, '.git', 'info', 'exclude'), `${hidden}*\n`);
  await writeFile(join(project, `${hidden}.txt`), 'ignored\n');
  assert.deepEqual(await readProjectDiff(project), result);
  git(project, 'add', 'schedule.txt');
  const diff = await readProjectDiff(project);
  assert.match(diff.staged.patch, /\+Dock at 08:15\n/);
  assert.deepEqual(diff.unstaged, empty);
  assert.deepEqual(diff.untracked, []);
});

test('does not discover a parent Git repository or follow a .git file or symlink', {skip: noBackend}, async t => {
  const {root, project} = await fixture(t);
  await tracked(root);
  assert.deepEqual(await readProjectDiff(project), {status: 'not-repository'});
  const metadata = join(project, '.git');
  await writeFile(metadata, 'gitdir: ../.git\n');
  await assert.rejects(readProjectDiff(project), /without redirects/);
  await rm(metadata);
  await symlink(join(root, '.git'), metadata, directoryLink);
  await assert.rejects(readProjectDiff(project), /without redirects/);
});

test('does not import outside objects or use an index redirected outside the project', {skip: noBackend || !isLinux}, async t => {
  const {root, project} = await fixture(t);
  await tracked(project);
  const metadata = join(project, '.git');
  await rename(join(metadata, 'objects'), join(root, 'outside-objects'));
  await mkdir(join(metadata, 'objects', 'info'), {recursive: true});
  await writeFile(join(metadata, 'objects', 'info', 'alternates'), `${join(root, 'outside-objects')}\n`);
  await assert.rejects(readProjectDiff(project), /bad object|bad revision|not a valid object/);
  await rm(join(metadata, 'objects'), {recursive: true});
  await rename(join(root, 'outside-objects'), join(metadata, 'objects'));
  await rename(join(metadata, 'index'), join(root, 'outside-index'));
  await symlink(join(root, 'outside-index'), join(metadata, 'index'));
  await assert.rejects(readProjectDiff(project), /without redirects/);
});

test('repository config and attributes cannot launch diff, filter, textconv, or fsmonitor helpers', {skip: noBackend || !isLinux}, async t => {
  const {root, project} = await fixture(t);
  await tracked(project);
  const called = join(root, 'called');
  const helper = join(project, 'helper');
  await writeFile(helper, `#!/bin/sh\nprintf called > '${called}'\ncat\n`, {mode: 0o700});
  await writeFile(join(project, '.gitattributes'), '*.txt diff=project filter=project\n');
  git(project, 'config', 'diff.external', helper);
  git(project, 'config', 'diff.project.textconv', helper);
  git(project, 'config', 'filter.project.clean', helper);
  git(project, 'config', 'core.fsmonitor', helper);
  await writeFile(join(project, 'schedule.txt'), 'Dock at 08:15\n');
  const diff = await readProjectDiff(project);
  assert.equal(diff.status, 'changed');
  assert.match(diff.unstaged.patch, /\+Dock at 08:15\n/);
  await assert.rejects(lstat(called), {code: 'ENOENT'});
});

test('does not follow a worktree symlink to outside file contents', {skip: noBackend || !isLinux}, async t => {
  const {root, project} = await fixture(t);
  await mkdir(join(project, 'nested'));
  await tracked(project, 'nested/schedule.txt');
  await mkdir(join(root, 'outside'));
  await writeFile(join(root, 'outside', 'schedule.txt'), 'outside content must not appear\n');
  await rm(join(project, 'nested'), {recursive: true});
  await symlink(join(root, 'outside'), join(project, 'nested'), 'dir');
  const diff = await readProjectDiff(project);
  assert.equal(diff.status, 'changed');
  if (diff.status === 'changed') {
    assert.match(diff.unstaged.patch, /-Dock at 07:30\n/);
    assert.doesNotMatch(diff.unstaged.patch, /outside content must not appear/);
  }
});

test('does not follow an embedded Git pointer when a tracked file becomes a directory', {skip: noBackend}, async t => {
  const {root, project} = await fixture(t);
  await tracked(root);
  await tracked(project);
  await rm(join(project, 'schedule.txt'));
  await mkdir(join(project, 'schedule.txt'));
  await writeFile(join(project, 'schedule.txt', '.git'), `gitdir: ${join(root, '.git')}\n`);
  const diff = await readProjectDiff(project);
  assert.equal(diff.status, 'changed');
  if (diff.status === 'changed') {
    assert.deepEqual(diff.unstaged.files, [{path: 'schedule.txt', added: 0, removed: 1}]);
    assert.match(diff.unstaged.patch, /-Dock at 07:30\n/);
  }
});

test('rejects a symlink substituted for the registered project root', {skip: noBackend}, async t => {
  const {root, project} = await fixture(t);
  const outside = join(root, 'outside');
  await mkdir(outside);
  await tracked(outside);
  await rm(project, {recursive: true});
  await symlink(outside, project, directoryLink);
  await assert.rejects(readProjectDiff(project), /without redirects/);
});

test('an open project capability is not redirected if its path is replaced', {skip: noBackend || !isLinux}, async t => {
  const {root, project} = await fixture(t);
  const replaced = join(root, 'replaced');
  const outside = join(root, 'outside');
  await mkdir(outside);
  await writeFile(join(outside, 'only-outside'), 'outside');
  const capability = native.openDiffProjectRoot(project);
  t.after(() => capability.close());
  await rename(project, replaced);
  await symlink(outside, project, directoryLink);
  assert.equal(capability.open(['only-outside'], false) ?? null, null);
});
