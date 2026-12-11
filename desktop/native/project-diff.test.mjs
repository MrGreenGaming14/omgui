import {execFileSync} from 'node:child_process';
import {lstat, mkdir, mkdtemp, rename, rm, symlink, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import assert from 'node:assert/strict';
import {test} from 'node:test';
import {tsImport} from 'tsx/esm/api';

const {readProjectDiff: loadDiff} = await tsImport('../host/projectDiff.ts', import.meta.url);

// Git runs against a pinned Linux project descriptor, not a path another process can redirect.
const isLinux = process.platform === 'linux';
const native = isLinux ? createRequire(import.meta.url)('./omgui_app.node') : null;
const readProjectDiff = root => loadDiff(root, native);

async function fixture(t) {
  const root = await mkdtemp(join(tmpdir(), 'omgui-project-diff-test-'));
  t.after(() => rm(root, {force: true, recursive: true}));
  const project = join(root, 'project');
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

test('loads the actual patch and counts, distinguishes a clean tree, and includes staged changes', {skip: !isLinux}, async t => {
  const {project} = await fixture(t);
  const name = 'dock schedule.txt';
  await tracked(project, name);
  assert.deepEqual(await readProjectDiff(project), {status: 'clean'});
  await writeFile(join(project, name), 'Dock at 08:15\n');
  for (const staged of [false, true]) {
    if (staged) git(project, 'add', '--', name);
    const result = await readProjectDiff(project);
    assert.equal(result.status, 'changed');
    if (result.status !== 'changed') return;
    assert.deepEqual(result.files, [{path: name, added: 1, removed: 1}]);
    assert.match(result.patch, /-Dock at 07:30\n\+Dock at 08:15\n/);
  }
});

test('unborn and untracked files do not require a HEAD commit', {skip: !isLinux}, async t => {
  const {project} = await fixture(t);
  git(project, 'init', '-q');
  await writeFile(join(project, 'schedule.txt'), 'Dock at 08:15\n');
  assert.deepEqual(await readProjectDiff(project), {status: 'changed', files: [{path: 'schedule.txt', untracked: true}], patch: ''});
  await writeFile(join(project, '.git', 'info', 'exclude'), ':hidden*\n');
  await writeFile(join(project, ':hidden.txt'), 'ignored\n');
  assert.deepEqual((await readProjectDiff(project)).files, [{path: 'schedule.txt', untracked: true}]);
  git(project, 'add', 'schedule.txt');
  const staged = await readProjectDiff(project);
  assert.equal(staged.status, 'changed');
  if (staged.status === 'changed') assert.match(staged.patch, /\+Dock at 08:15\n/);
});

test('does not discover a parent Git repository or follow a .git file or symlink', {skip: !isLinux}, async t => {
  const {root, project} = await fixture(t);
  await tracked(root);
  assert.deepEqual(await readProjectDiff(project), {status: 'not-repository'});
  const metadata = join(project, '.git');
  await writeFile(metadata, 'gitdir: ../.git\n');
  await assert.rejects(readProjectDiff(project), /without redirects/);
  await rm(metadata);
  await symlink(join(root, '.git'), metadata, 'dir');
  await assert.rejects(readProjectDiff(project), /without redirects/);
});

test('does not import outside objects or use an index redirected outside the project', {skip: !isLinux}, async t => {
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

test('repository config and attributes cannot launch diff, filter, textconv, or fsmonitor helpers', {skip: !isLinux}, async t => {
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
  if (diff.status === 'changed') assert.match(diff.patch, /\+Dock at 08:15\n/);
  await assert.rejects(lstat(called), {code: 'ENOENT'});
});

test('does not follow a worktree symlink to outside file contents', {skip: !isLinux}, async t => {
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
    assert.match(diff.patch, /-Dock at 07:30\n/);
    assert.doesNotMatch(diff.patch, /outside content must not appear/);
  }
});

test('does not follow an embedded Git pointer when a tracked file becomes a directory', {skip: !isLinux}, async t => {
  const {root, project} = await fixture(t);
  await tracked(root);
  await tracked(project);
  await rm(join(project, 'schedule.txt'));
  await mkdir(join(project, 'schedule.txt'));
  await writeFile(join(project, 'schedule.txt', '.git'), `gitdir: ${join(root, '.git')}\n`);
  const diff = await readProjectDiff(project);
  assert.equal(diff.status, 'changed');
  if (diff.status === 'changed') {
    assert.deepEqual(diff.files, [{path: 'schedule.txt', added: 0, removed: 1}]);
    assert.match(diff.patch, /-Dock at 07:30\n/);
  }
});

test('rejects a symlink substituted for the registered project root', {skip: !isLinux}, async t => {
  const {root, project} = await fixture(t);
  const outside = join(root, 'outside');
  await mkdir(outside);
  await tracked(outside);
  await rm(project, {recursive: true});
  await symlink(outside, project, 'dir');
  await assert.rejects(readProjectDiff(project), /without redirects/);
});

test('an open project capability is not redirected if its path is replaced', {skip: !isLinux}, async t => {
  const {root, project} = await fixture(t);
  const replaced = join(root, 'replaced');
  const outside = join(root, 'outside');
  await mkdir(outside);
  await writeFile(join(outside, 'only-outside'), 'outside');
  const capability = native.openDiffProjectRoot(project);
  t.after(() => capability.close());
  await rename(project, replaced);
  await symlink(outside, project, 'dir');
  assert.equal(capability.open(['only-outside'], false) ?? null, null);
});
