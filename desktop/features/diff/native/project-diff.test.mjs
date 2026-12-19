import {execFileSync} from 'node:child_process';
import {lstat, mkdir, mkdtemp, readFile, readdir, realpath, rename, rm, symlink, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import assert from 'node:assert/strict';
import {test} from 'node:test';
import {tsImport} from 'tsx/esm/api';

export const platforms = ['linux', 'win32', 'darwin'];
export const verificationInputs = [
  'desktop/tsconfig.json', 'tooling/tsconfig.json',
  'crates/omgui-project-files/src/platform/diff/', 'crates/omgui-project-files/src/platform/macos.rs',
  'crates/omgui-project-files/src/platform/sandbox.rs', 'crates/omgui-project-files/src/platform/cli.rs',
  'desktop/addon/bindings/files/src/platform/project_diff.rs',
];

const isLinux = process.platform === 'linux';
const isWindows = process.platform === 'win32';
const isMac = process.platform === 'darwin';
const helper = fileURLToPath(new URL('../../../native/omgui-files', import.meta.url));
if (isMac) process.env.OMGUI_FILES_HELPER ??= helper;
const configuredHelper = process.env.OMGUI_FILES_HELPER;

const {readProjectDiff: loadDiff} = await tsImport('../host/projectDiff.ts', import.meta.url);

const native = createRequire(import.meta.url)('../../../native/omgui_app.node');
const directoryLink = isWindows ? 'junction' : 'dir';
const readProjectDiff = root => loadDiff(root, native);

async function fixture(t) {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'omgui-project-diff-test-')));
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

test('compares HEAD, index and working files separately without changing the checkout', async t => {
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

test('reports rename paths, binary status and a recreated untracked path independently', async t => {
  const {project} = await fixture(t);
  const previousPath = isWindows ? 'original name.txt' : 'original\tname\n.txt';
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

test('intent-to-add is unstaged and staged Git pointers need no nested checkout', async t => {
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

if (!isLinux) test('case-insensitive checkout matches the tracked name after a casing change', async t => {
  const {project} = await fixture(t);
  await tracked(project);
  git(project, 'config', 'core.ignorecase', 'true');
  await rename(join(project, 'schedule.txt'), join(project, 'Schedule.txt'));
  assert.deepEqual(await readProjectDiff(project), {status: 'clean'});
});

test('unborn and untracked files do not require a HEAD commit', async t => {
  const {project} = await fixture(t);
  git(project, 'init', '-q');
  await writeFile(join(project, 'schedule.txt'), 'Dock at 08:15\n');
  const empty = {files: [], patch: ''};
  const result = {status: 'changed', staged: empty, unstaged: empty, untracked: ['schedule.txt']};
  assert.deepEqual(await readProjectDiff(project), result);
  const hidden = isWindows ? 'hidden' : ':hidden';
  await writeFile(join(project, '.git', 'info', 'exclude'), `${hidden}*\n`);
  await writeFile(join(project, `${hidden}.txt`), 'ignored\n');
  assert.deepEqual(await readProjectDiff(project), result);
  git(project, 'add', 'schedule.txt');
  const diff = await readProjectDiff(project);
  assert.match(diff.staged.patch, /\+Dock at 08:15\n/);
  assert.deepEqual(diff.unstaged, empty);
  assert.deepEqual(diff.untracked, []);
});

test('does not discover a parent Git repository or follow a .git file or symlink', async t => {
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

if (!isWindows) test('does not import outside objects or use an index redirected outside the project', async t => {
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

if (!isWindows) test('repository config and attributes cannot launch diff, filter, textconv, or fsmonitor helpers', async t => {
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

if (!isWindows) test('does not follow a worktree symlink to outside file contents', async t => {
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

test('does not follow an embedded Git pointer when a tracked file becomes a directory', async t => {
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

test('rejects a symlink substituted for the registered project root', async t => {
  const {root, project} = await fixture(t);
  const outside = join(root, 'outside');
  await mkdir(outside);
  await tracked(outside);
  await rm(project, {recursive: true});
  await symlink(outside, project, directoryLink);
  await assert.rejects(readProjectDiff(project), /without redirects/);
});

if (isLinux) test('an open project capability is not redirected if its path is replaced', async t => {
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

if (isMac) test('an open session never shows a replacement after its root is renamed', async t => {
  const {root, project} = await fixture(t);
  await writeFile(join(project, 'inside'), 'inside');
  const outside = join(root, 'outside');
  await mkdir(outside);
  await writeFile(join(outside, 'only-outside'), 'outside');
  const capability = native.openDiffProjectRoot(project);
  t.after(() => capability.close());
  assert.equal(await capability.directory([]), true);
  await rename(project, join(root, 'replaced'));
  await symlink(outside, project, directoryLink);
  const listed = await capability.list([], 10, 5_000).then(entries => entries.map(entry => entry.name), error => error);
  if (Array.isArray(listed)) assert.deepEqual(listed, ['inside']);
  else assert.match(listed.message, /without redirects|helper failed/);
  assert.equal(await capability.read(['only-outside'], 100).catch(() => null), null);
});

async function unicodeRepository(t, precompose) {
  const {project} = await fixture(t);
  git(project, 'init', '-q');
  if (precompose === undefined) git(project, 'config', '--unset', 'core.precomposeunicode');
  else git(project, 'config', 'core.precomposeunicode', precompose);
  return project;
}

if (isMac) test('a tracked name stored decomposed on disk matches its precomposed index entry', async t => {
  const project = await unicodeRepository(t, 'true');
  await writeFile(join(project, 'cafe\u0301.txt'), 'menu\n');
  git(project, 'add', '--', '.');
  git(project, 'commit', '-qm', 'Menu');
  assert.deepEqual(git(project, 'ls-files', '-z').split('\0').filter(Boolean), ['caf\u00e9.txt']);
  assert.deepEqual(await readProjectDiff(project), {status: 'clean'});
});

for (const precompose of ['true', 'false', undefined]) {
  if (isMac) test(`untracked decomposed names follow core.precomposeunicode=${precompose ?? 'unset'}`, async t => {
    const project = await unicodeRepository(t, precompose);
    await writeFile(join(project, '.gitignore'), 'pi\u00f1a*\n');
    await writeFile(join(project, 'pin\u0303a.txt'), 'ignored when precomposed\n');
    await writeFile(join(project, 'nin\u0303o.txt'), 'untracked\n');
    const {untracked} = await readProjectDiff(project);
    assert.deepEqual(untracked.sort(), precompose === 'true'
      ? ['.gitignore', 'ni\u00f1o.txt']
      : ['.gitignore', 'nin\u0303o.txt', 'pin\u0303a.txt']);
  });
}

if (isMac) test('a nested ignore rule still applies under a tracked folder whose case changed', async t => {
  const {project} = await fixture(t);
  git(project, 'init', '-q');
  await mkdir(join(project, 'src'));
  await writeFile(join(project, 'src', '.gitignore'), 'build.log\n');
  await writeFile(join(project, 'src', 'main.txt'), 'main\n');
  git(project, 'add', '--', '.');
  git(project, 'commit', '-qm', 'Source');
  git(project, 'config', 'core.ignorecase', 'true');
  await rename(join(project, 'src'), join(project, 'Src'));
  await writeFile(join(project, 'Src', 'build.log'), 'ignored\n');
  await writeFile(join(project, 'Src', 'new.txt'), 'new\n');
  const diff = await readProjectDiff(project);
  assert.equal(diff.status, 'changed');
  assert.deepEqual(diff.untracked, ['Src/new.txt']);
  assert.deepEqual([diff.staged.files, diff.unstaged.files], [[], []]);
});

async function indexAlias(project, name) {
  const blob = git(project, 'hash-object', '-w', '--', join(project, 'a.txt')).trim();
  git(project, 'update-index', '--add', '--cacheinfo', `100644,${blob},${name}`);
}

async function caseInsensitive(volume) {
  const directory = await mkdtemp(join(volume, 'omgui-case-probe-'));
  try {
    await writeFile(join(directory, 'probe'), '');
    return await lstat(join(directory, 'PROBE')).then(() => true, error => {
      if (error.code === 'ENOENT') return false;
      throw error;
    });
  } finally {
    await rm(directory, {force: true, recursive: true});
  }
}

const collision = /differ only by case or Unicode form/;

if (isMac) test('index spellings that the scratch folder would merge are refused', async t => {
  const scratchFolds = await caseInsensitive(await realpath(tmpdir()));
  for (const ignorecase of ['true', 'false']) {
    const {project} = await fixture(t);
    await tracked(project, 'a.txt');
    git(project, 'config', 'core.ignorecase', ignorecase);
    await indexAlias(project, 'A.txt');
    if (ignorecase === 'true' || scratchFolds) {
      await assert.rejects(readProjectDiff(project), collision, `ignorecase=${ignorecase}`);
    } else {
      assert.deepEqual((await readProjectDiff(project)).unstaged.files, [{path: 'A.txt', added: 0, removed: 1}]);
    }
  }
});

if (isMac) test('a tracked file and a tracked folder that differ only by case are refused under ignorecase', async t => {
  const {project} = await fixture(t);
  await mkdir(join(project, 'a'));
  await tracked(project, 'a/keep');
  const commit = git(project, 'rev-parse', 'HEAD').trim();
  git(project, 'update-index', '--add', '--cacheinfo', `160000,${commit},A`);
  git(project, 'config', 'core.ignorecase', 'true');
  await assert.rejects(readProjectDiff(project), collision);
});

function wrapNative(overrides) {
  return {
    ...native,
    openDiffProjectRoot(path) {
      const real = native.openDiffProjectRoot(path);
      const handle = {
        directory: segments => real.directory(segments),
        list: (segments, limit, remainingMs) => real.list(segments, limit, remainingMs),
        read: (segments, limit) => real.read(segments, limit),
        snapshot: (segments, target, remaining) => real.snapshot(segments, target, remaining),
        close: () => real.close(),
      };
      return {...handle, ...overrides(handle)};
    },
  };
}

if (isMac) test('a tracked file that vanishes before its snapshot cannot borrow another spelling in scratch', async t => {
  const scratchFolds = await caseInsensitive(await realpath(tmpdir()));
  const {project} = await fixture(t);
  await tracked(project, 'a.txt');
  git(project, 'config', 'core.ignorecase', 'false');
  await indexAlias(project, 'A.txt');
  let vanished = 0;
  const vanishing = wrapNative(handle => ({
    list: async (segments, limit, remainingMs) => {
      const entries = await handle.list(segments, limit, remainingMs);
      return segments.length ? entries : [...entries, {name: 'A.txt', kind: 'file'}];
    },
    snapshot: (segments, target, remaining) => {
      if (segments.join('/') !== 'A.txt') return handle.snapshot(segments, target, remaining);
      vanished++;
      return Promise.resolve(null);
    },
  }));
  if (scratchFolds) await assert.rejects(loadDiff(project, vanishing), collision);
  else assert.deepEqual((await loadDiff(project, vanishing)).unstaged.files, [{path: 'A.txt', added: 0, removed: 1}]);
  assert.equal(vanished, 1);
});

if (isMac) test('a committed ignore file spelled in another case diffs clean', async t => {
  const {project} = await fixture(t);
  git(project, 'init', '-q');
  await writeFile(join(project, '.GITIGNORE'), 'build.log\n');
  await writeFile(join(project, '.GITATTRIBUTES'), '*.txt text\n');
  await writeFile(join(project, 'keep.txt'), 'kept\n');
  git(project, 'add', '--', '.GITIGNORE', '.GITATTRIBUTES', 'keep.txt');
  git(project, 'commit', '-qm', 'Controls');
  await writeFile(join(project, 'build.log'), 'ignored\n');
  const diff = await readProjectDiff(project);
  assert.deepEqual(diff, await caseInsensitive(project)
    ? {status: 'clean'}
    : {status: 'changed', staged: {files: [], patch: ''}, unstaged: {files: [], patch: ''}, untracked: ['build.log']});
});

if (isMac) test('a committed ignore file in another case is refused when only the scratch folder would read it', async t => {
  const scratchFolds = await caseInsensitive(await realpath(tmpdir()));
  const {project} = await fixture(t);
  git(project, 'init', '-q');
  await writeFile(join(project, '.GITIGNORE'), 'build.log\n');
  git(project, 'add', '--', '.GITIGNORE');
  git(project, 'commit', '-qm', 'Ignore');
  await writeFile(join(project, 'build.log'), 'not ignored by a case-sensitive project\n');
  let probed = 0;
  const caseSensitiveSource = wrapNative(handle => ({
    snapshot: (segments, target, remaining) => {
      if (segments.join('/') !== '.gitignore') return handle.snapshot(segments, target, remaining);
      probed++;
      return Promise.resolve(null);
    },
  }));
  if (scratchFolds) await assert.rejects(loadDiff(project, caseSensitiveSource), collision);
  else assert.deepEqual((await loadDiff(project, caseSensitiveSource)).untracked, ['build.log']);
  assert.equal(probed, 1);
});

if (isMac) test('a case-sensitive scratch folder still applies an ignore file the project reads in another case', async t => {
  const {project} = await fixture(t);
  assert.ok(await caseInsensitive(project), 'this test needs the project on a case-insensitive volume');
  git(project, 'init', '-q');
  await writeFile(join(project, '.GITIGNORE'), 'build.log\n');
  git(project, 'add', '--', '.GITIGNORE');
  git(project, 'commit', '-qm', 'Ignore');
  await writeFile(join(project, 'build.log'), 'ignored\n');
  const images = await realpath(await mkdtemp(join(tmpdir(), 'omgui-diff-scratch-')));
  const image = join(images, 'scratch.dmg');
  const volume = join(images, 'volume');
  execFileSync('hdiutil', ['create', '-quiet', '-size', '32m', '-fs', 'Case-sensitive APFS', '-volname', 'omgui-diff-scratch', image]);
  execFileSync('hdiutil', ['attach', '-quiet', '-nobrowse', '-mountpoint', volume, image]);
  t.after(async () => {
    execFileSync('hdiutil', ['detach', '-quiet', '-force', volume]);
    await rm(images, {force: true, recursive: true});
  });
  const temporary = process.env.TMPDIR;
  process.env.TMPDIR = volume;
  t.after(() => { process.env.TMPDIR = temporary; });
  assert.equal(await caseInsensitive(volume), false);
  assert.deepEqual(await readProjectDiff(project), {status: 'clean'});
});

if (isMac) test('a folder named like an ignore file in another case is not read as one', async t => {
  const {project} = await fixture(t);
  git(project, 'init', '-q');
  await mkdir(join(project, '.GITIGNORE'));
  await writeFile(join(project, '.GITIGNORE', 'inside.txt'), 'inside\n');
  const {untracked} = await readProjectDiff(project);
  assert.deepEqual(untracked, ['.GITIGNORE/inside.txt']);
});

if (isMac) test('an ignore file spelled in another case applies where the project folder ignores case', async t => {
  const {project} = await fixture(t);
  git(project, 'init', '-q');
  await writeFile(join(project, '.GITIGNORE'), 'build.log\n');
  await writeFile(join(project, 'build.log'), 'ignored\n');
  await writeFile(join(project, 'keep.txt'), 'kept\n');
  const {untracked} = await readProjectDiff(project);
  const expected = await caseInsensitive(project) ? ['.GITIGNORE', 'keep.txt'] : ['.GITIGNORE', 'build.log', 'keep.txt'];
  assert.deepEqual(untracked.sort(), expected);
});

if (isMac) test('listing two spellings of one name under ignorecase is refused', async t => {
  const {project} = await fixture(t);
  await tracked(project, 'a.txt');
  git(project, 'config', 'core.ignorecase', 'true');
  const doubled = wrapNative(handle => ({
    list: async (segments, limit, remainingMs) => {
      const entries = await handle.list(segments, limit, remainingMs);
      return segments.length ? entries : [...entries, {name: 'A.txt', kind: 'file'}];
    },
  }));
  await assert.rejects(loadDiff(project, doubled), collision);
});

if (isMac) test('conflict stages of one path are mirrored, not reported as a name collision', async t => {
  const {project} = await fixture(t);
  await tracked(project, 'a.txt');
  const blob = git(project, 'rev-parse', ':a.txt').trim();
  git(project, 'rm', '-q', '--cached', 'a.txt');
  execFileSync('git', ['update-index', '--index-info'], {
    cwd: project, input: [1, 2, 3].map(stage => `100644 ${blob} ${stage}\ta.txt`).join('\n') + '\n',
    env: {PATH: process.env.PATH, HOME: project, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: join(project, '.no-git-config')},
  });
  let mirrored = 0;
  const counting = wrapNative(handle => ({
    snapshot: async (segments, target, remaining) => {
      const copied = await handle.snapshot(segments, target, remaining);
      if (segments.join('/') === 'a.txt' && copied !== null) mirrored++;
      return copied;
    },
  }));
  const outcome = await loadDiff(project, counting).catch(error => error);
  assert.equal(mirrored, 1);
  assert.doesNotMatch(String(outcome?.message ?? ''), collision);
});

async function withHelper(t, script) {
  const path = join(await realpath(await mkdtemp(join(tmpdir(), 'omgui-diff-helper-'))), 'omgui-files');
  t.after(() => rm(join(path, '..'), {force: true, recursive: true}));
  if (script) await writeFile(path, script, {mode: 0o755});
  process.env.OMGUI_FILES_HELPER = path;
  t.after(() => {
    if (configuredHelper === undefined) delete process.env.OMGUI_FILES_HELPER;
    else process.env.OMGUI_FILES_HELPER = configuredHelper;
  });
  return path;
}

if (isMac) test('a missing, failing or silent helper fails the diff instead of reading unconfined', async t => {
  const {project} = await fixture(t);
  await tracked(project);
  for (const script of [undefined, '#!/bin/sh\nexit 1\n', '#!/bin/sh\nexec /bin/sleep 30\n']) {
    await withHelper(t, script);
    const started = Date.now();
    await assert.rejects(readProjectDiff(project), /project diff helper failed/, script ?? 'missing');
    assert.ok(Date.now() - started < 8_000);
  }
});

if (isMac) test('close returns at once and fails a listing waiting on a stalled helper', async t => {
  const {root, project} = await fixture(t);
  const pidFile = join(root, 'helper.pid');
  const start = 4 + Buffer.byteLength(JSON.stringify({op: 'start', root: project}));
  await withHelper(t, [
    '#!/bin/sh',
    `/bin/dd bs=1 count=${start} <&0 >/dev/null 2>&1`,
    `printf '\\000\\000\\000\\022{"status":"ready"}' >&0`,
    '/bin/dd bs=1 count=1 <&0 >/dev/null 2>&1',
    `echo $$ > '${pidFile}.tmp' && /bin/mv '${pidFile}.tmp' '${pidFile}'`,
    'exec /bin/sleep 30',
    '',
  ].join('\n'));
  const stalled = native.openDiffProjectRoot(project);
  const pending = stalled.list([], 10, 30_000);
  for (let i = 0; i < 250 && !await readFile(pidFile, 'utf8').catch(() => ''); i++) {
    await new Promise(resolve => setTimeout(resolve, 20));
  }
  const pid = Number(await readFile(pidFile, 'utf8').catch(() => ''));
  assert.ok(Number.isInteger(pid) && pid > 0, 'the fake helper never received the listing request');
  const started = Date.now();
  stalled.close();
  assert.ok(Date.now() - started < 1_000);
  await assert.rejects(pending, /The project directory is closed\./);
  for (let i = 0; i < 50 && isRunning(pid); i++) await new Promise(resolve => setTimeout(resolve, 20));
  assert.equal(isRunning(pid), false);
});

function isRunning(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

if (isMac) test('an exhausted traversal budget is refused before the helper is asked to list', async t => {
  const {project} = await fixture(t);
  await tracked(project);
  const realNow = Date.now;
  t.after(() => { Date.now = realNow; });
  let listed = 0;
  const expiring = wrapNative(handle => ({
    directory: async segments => {
      const found = await handle.directory(segments);
      if (segments.join('/') === '.git/objects') Date.now = () => realNow() + 60_000;
      return found;
    },
    list: (...args) => {
      listed++;
      return handle.list(...args);
    },
  }));
  await assert.rejects(loadDiff(project, expiring), /traversal limit/);
  assert.equal(listed, 0);
  const capability = native.openDiffProjectRoot(project);
  t.after(() => capability.close());
  await assert.rejects(capability.list([], 10, 0), /traversal limit/);
});
