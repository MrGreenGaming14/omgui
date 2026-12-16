import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {delimiter, join} from 'node:path';
import {test, type TestContext} from 'node:test';
import {task} from './index.ts';

const fakeGh = `
const fs = require('node:fs');
const [action, ...args] = process.argv.slice(2);
const value = flag => args[args.indexOf(flag) + 1];
const file = process.env.TASK_PR;
const pr = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : null;
const save = value => fs.writeFileSync(file, JSON.stringify(value));
if (action === 'list') console.log(JSON.stringify(pr && pr.branch === value('--head') ? [{...pr, baseRefName: pr.base}] : []));
else if (action === 'view') {
  if (![pr.branch, String(pr.number), pr.url].includes(args[0])) throw Error('not found');
  console.log(JSON.stringify({...pr, headRefName: pr.branch, baseRefName: pr.base}));
} else if (action === 'edit' && args.includes('--add-label')) {
  if (pr.base === 'main' || pr.isDraft) throw Error('invalid automerge target');
  save({...pr, labels: [...pr.labels, {name: value('--add-label')}]});
} else if (action === 'edit' && args.includes('--remove-label')) {
  const head = require('node:child_process').execFileSync('git', ['rev-parse', 'origin/' + pr.branch], {encoding:'utf8'}).trim();
  if (value('--remove-label') === 'conflict' && head === pr.headRefOid) throw Error('not pushed');
  save({...pr, headRefOid: head, labels: pr.labels.filter(label => label.name !== value('--remove-label'))});
} else if (action === 'create' || action === 'edit') {
  if ((action === 'create') === Boolean(pr)) throw Error('incorrect PR lifecycle');
  const headRefOid = require('node:child_process').execFileSync('git', ['rev-parse', 'HEAD'], {encoding:'utf8'}).trim();
  save({number: 17, url: 'https://example.test/17', state: 'OPEN', headRefOid, labels: pr?.labels ?? [{name:'conflict'}], statusCheckRollup: [{conclusion:'SUCCESS'}, {state:'PENDING'}],
    branch: pr?.branch ?? value('--head'), isDraft: pr?.isDraft ?? args.includes('--draft'),
    base: args.includes('--base') ? value('--base') : pr.base, title: value('--title'), body: value('--body')});
  console.log('https://example.test/17');
} else if (action === 'ready') save({...pr, isDraft: args.includes('--undo')});
else throw Error(action);
`;

function fixture(t: TestContext, base = 'origin/main') {
  const dir = mkdtempSync(join(tmpdir(), 'omgui task '));
  const root = join(dir, 'repo');
  const remote = join(dir, 'remote.git');
  const path = join(dir, 'omgui-tasks', 'add-file');
  const file = join(dir, 'pull.json');
  const original = process.env;
  process.env = {...original, PATH: dir + delimiter + original.PATH, TASK_PR: file, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: join(dir, 'gitconfig')};
  t.after(() => {
    process.env = original;
    rmSync(dir, {recursive: true, force: true});
  });
  if (process.platform === 'win32') copyFileSync(process.execPath, join(dir, 'gh.exe'));
  else writeFileSync(join(dir, 'gh'), '#!/bin/sh\nexec node "$@"\n', {mode: 0o755});
  function git(cwd: string, ...args: string[]) {
    return execFileSync('git', args, {cwd, encoding: 'utf8', stdio: 'pipe'}).trim();
  }
  git(dir, 'init', '--bare', '-b', 'main', remote);
  git(dir, 'init', '-b', 'main', root);
  git(root, 'config', 'user.email', 'task@example.test');
  git(root, 'config', 'user.name', 'Task test');
  git(root, 'remote', 'add', 'origin', remote);
  mkdirSync(join(root, 'desktop'));
  mkdirSync(join(root, 'tooling'));
  writeFileSync(join(root, '.gitignore'), 'ignored\ndesktop/dist/\ndesktop/native/*.node\n');
  writeFileSync(join(root, 'pr'), fakeGh);
  writeFileSync(join(root, 'tracked'), 'initial');
  writeFileSync(join(root, 'desktop/package.json'), JSON.stringify({scripts: {lint: 'node lint.cjs'}}));
  writeFileSync(join(root, 'tooling/omgui-dev.mjs'), `
    import assert from 'node:assert/strict';
    import {existsSync, readFileSync} from 'node:fs';
    assert.deepEqual(process.argv.slice(2), ['verify', '--affected', '--base', process.env.TASK_BASE]);
    if (!process.env.PROVISIONED || existsSync('broken')) process.exit(1);
    if (existsSync('tracked')) {
      const source = readFileSync('tracked', 'utf8');
      assert.equal(readFileSync('desktop/native/omgui_app.node', 'utf8'), source);
      assert.equal(readFileSync('desktop/dist/renderer', 'utf8'), source);
    }`);
  writeFileSync(join(root, 'desktop/lint.cjs'), `if (require('node:fs').existsSync('../bad-lint')) process.exit(1);`);
  git(root, 'add', '.');
  git(root, 'commit', '-m', 'Initial');
  git(root, 'push', 'origin', 'main');
  const doctor = (cwd: string, {fix}: {fix: boolean}) => {
    const renderer = join(cwd, 'desktop/dist/renderer');
    if (fix && existsSync(join(cwd, 'tracked'))) {
      mkdirSync(join(cwd, 'desktop/dist'), {recursive: true});
      mkdirSync(join(cwd, 'desktop/native'), {recursive: true});
      copyFileSync(join(cwd, 'tracked'), renderer);
      copyFileSync(join(cwd, 'tracked'), join(cwd, 'desktop/native/omgui_app.node'));
    }
    return {ok: existsSync(renderer), tools: [], env: {PROVISIONED: '1'}};
  };
  process.env.TASK_BASE = base.startsWith('origin/') ? base : `origin/${base}`;
  if (base !== 'origin/main') {
    const parent = process.env.TASK_BASE.slice(7);
    git(root, 'branch', parent);
    git(root, 'push', 'origin', parent);
  }
  task(root, ['start', 'add-file'], {issue: '234', base: base === 'origin/main' ? undefined : base}, doctor);
  const ship = (options = {}) => task(path, ['ship'], options, doctor);
  const done = () => task(path, ['done'], {}, doctor);
  const pr = () => JSON.parse(readFileSync(file, 'utf8'));
  return {root, path, remote, git, ship, done, pr, file, doctor};
}

test('ship includes new and tracked files only from the task, updates its draft and removes only the merged head', t => {
  const {root, path, remote, git, ship, done, pr, file, doctor} = fixture(t);
  writeFileSync(join(root, 'outside'), 'do not touch');
  writeFileSync(join(path, 'new file'), 'new');
  writeFileSync(join(path, 'ignored'), 'private');
  writeFileSync(join(path, 'tracked'), 'updated');
  const draft = ship({draft: true});
  assert.equal('draft' in draft && draft.draft, true);
  assert.equal(git(remote, 'show', 'task/add-file:new file'), 'new');
  assert.equal(git(remote, 'show', 'task/add-file:tracked'), 'updated');
  assert.equal(git(remote, 'ls-tree', '--name-only', 'task/add-file', '--', 'outside', 'ignored'), '');
  assert.equal(git(root, 'status', '--porcelain'), '?? outside');
  assert.equal(pr().title, 'add file');
  assert.equal(pr().base, 'main');
  assert.match(pr().body, /Closes #234/);
  assert.throws(done, /not been merged/);
  git(path, 'rm', 'tracked');
  git(path, 'commit', '-m', 'Remove tracked file');
  const ready = ship();
  assert.equal('merge' in ready && ready.merge, 'manual');
  assert.match(pr().body, /Remove tracked file/);
  assert.equal(pr().isDraft, false);
  const result = task(root, ['list'], {}, doctor);
  assert.equal('tasks' in result && result.tasks[0].pr?.ci, 'pending');
  const merged = {...pr(), state: 'MERGED'};
  writeFileSync(file, JSON.stringify({...merged, headRefOid: git(path, 'rev-parse', 'HEAD^')}));
  assert.throws(done, /not been merged/);
  writeFileSync(file, JSON.stringify(merged));
  git(root, 'config', 'status.showUntrackedFiles', 'no');
  writeFileSync(join(path, 'unsaved'), 'keep');
  assert.throws(done, /modified|untracked/);
  assert.equal(readFileSync(join(path, 'unsaved'), 'utf8'), 'keep');
  rmSync(join(path, 'unsaved'));
  assert.throws(done, /ignored files remain/);
  assert.equal(readFileSync(join(path, 'ignored'), 'utf8'), 'private');
  rmSync(join(path, 'ignored'));
  done();
  assert.equal(existsSync(path), false);
  assert.equal(git(root, 'branch', '--list', 'task/add-file'), '');
});

test('ship verifies newly built desktop and addon artifacts instead of the ones provisioned on start', t => {
  const {path, ship} = fixture(t);
  writeFileSync(join(path, 'tracked'), 'changed source');
  ship();
  assert.equal(readFileSync(join(path, 'desktop/dist/renderer'), 'utf8'), 'changed source');
  assert.equal(readFileSync(join(path, 'desktop/native/omgui_app.node'), 'utf8'), 'changed source');
});

test('ship checks the remote PR base even when a bare local branch name was supplied', t => {
  const {root, path, git, ship} = fixture(t, 'task/parent');
  writeFileSync(join(root, 'tracked'), 'parent advanced');
  git(root, 'commit', '-am', 'New parent commit');
  git(root, 'push', 'origin', 'HEAD:refs/heads/task/parent');
  writeFileSync(join(path, 'feature'), 'change');
  assert.throws(() => ship(), /behind origin\/task\/parent/);
});

test('ship refuses staged squash-conflict markers even with no unmerged entries', t => {
  const {root, path, remote, git, ship} = fixture(t);
  writeFileSync(join(root, 'tracked'), 'other side');
  git(root, 'commit', '-am', 'Other side');
  writeFileSync(join(path, 'tracked'), 'ours');
  git(path, 'commit', '-am', 'Local');
  const original = git(path, 'rev-parse', 'HEAD');
  assert.throws(() => git(path, 'merge', '--squash', 'main'));
  git(path, 'add', 'tracked');
  assert.throws(() => ship(), /Conflict markers remain in: tracked/);
  assert.equal(git(path, 'rev-parse', 'HEAD'), original);
  assert.equal(git(remote, 'branch', '--list', 'task/add-file'), '');
});

test('ready stacked PRs opt into automerge until retargeted to main', t => {
  const {path, ship, file, pr} = fixture(t, 'origin/task/parent');
  writeFileSync(join(path, 'feature'), 'change');
  const ready = ship();
  assert.equal('merge' in ready && ready.merge, 'auto');
  assert.equal(pr().base, 'task/parent');
  assert.deepEqual(pr().labels, [{name: 'conflict'}, {name: 'automerge'}]);
  writeFileSync(file, JSON.stringify({...pr(), base: 'main'}));
  process.env.TASK_BASE = 'origin/main';
  const updated = ship();
  assert.equal('merge' in updated && updated.merge, 'manual');
  assert.equal(pr().base, 'main');
  assert.deepEqual(pr().labels, [{name: 'conflict'}]);
});

test('converting a stacked PR into a draft removes its automerge opt-in', t => {
  const {path, ship, pr} = fixture(t, 'origin/task/parent');
  writeFileSync(join(path, 'feature'), 'change');
  ship();
  const result = ship({draft: true});
  assert.equal('merge' in result && result.merge, 'draft');
  assert.equal(pr().isDraft, true);
  assert.deepEqual(pr().labels, [{name: 'conflict'}]);
});

test('behind-base refusal precedes verification; explicit rebase preserves changes', t => {
  const {root, path, git, ship, remote} = fixture(t);
  writeFileSync(join(root, 'tracked'), 'main change');
  git(root, 'commit', '-am', 'Advance main');
  git(root, 'push', 'origin', 'main');
  writeFileSync(join(path, 'other'), 'local');
  assert.throws(() => ship(), /behind origin\/main.*--rebase/);
  assert.equal(git(path, 'status', '--porcelain'), '?? other');
  ship({rebase: true});
  assert.equal(git(remote, 'show', 'task/add-file:other'), 'local');
  assert.equal(git(remote, 'show', 'task/add-file:tracked'), 'main change');
});

test('a failed check after rebasing a published task can be retried without losing remote changes', t => {
  const {root, path, git, ship, remote, pr} = fixture(t);
  writeFileSync(join(path, 'feature'), 'feature');
  ship({draft: true});
  const old = pr().headRefOid;
  writeFileSync(join(root, 'tracked'), 'advanced');
  git(root, 'commit', '-am', 'Advance main');
  git(root, 'push', 'origin', 'main');
  writeFileSync(join(path, 'broken'), 'bad');
  assert.throws(() => ship({rebase: true}), /verify --affected/);
  assert.equal(git(remote, 'rev-parse', 'task/add-file'), old);
  rmSync(join(path, 'broken'));
  ship({draft: true});
  assert.notEqual(pr().headRefOid, old);
  assert.equal(git(remote, 'show', 'task/add-file:feature'), 'feature');
  assert.equal(git(remote, 'show', 'task/add-file:tracked'), 'advanced');
  git(root, 'checkout', '--detach', 'origin/task/add-file');
  writeFileSync(join(root, 'parallel'), 'other contributor');
  git(root, 'add', 'parallel');
  git(root, 'commit', '-m', 'Another change');
  git(root, 'push', 'origin', 'HEAD:refs/heads/task/add-file');
  assert.throws(() => ship({rebase: true}), /Integrate changes/);
  assert.equal(git(remote, 'show', 'task/add-file:parallel'), 'other contributor');
});

test('unmerged index entries are not resolved by automatic staging', t => {
  const {root, path, git, ship} = fixture(t);
  writeFileSync(join(path, 'tracked'), 'local');
  git(path, 'commit', '-am', 'Local');
  writeFileSync(join(root, 'tracked'), 'different');
  git(root, 'commit', '-am', 'Remote');
  assert.throws(() => git(path, 'merge', 'main'));
  assert.throws(() => ship({rebase: true}), /conflicts/);
  assert.match(git(path, 'status', '--porcelain'), /UU tracked/);
});

test('sync never writes to main when it is the PR head rather than its base', t => {
  const {root, remote, file, git, doctor} = fixture(t);
  const headRefOid = git(root, 'rev-parse', 'main');
  git(root, 'checkout', '-b', 'maintenance');
  writeFileSync(join(root, 'tracked'), 'maintenance');
  git(root, 'commit', '-am', 'Maintenance change');
  git(root, 'push', 'origin', 'maintenance');
  writeFileSync(file, JSON.stringify({number: 17, headRefOid, branch: 'main', base: 'maintenance', state: 'OPEN', labels: []}));
  assert.throws(() => task(root, ['sync', '17'], {}, doctor), /Refusing to push directly to main/);
  assert.equal(git(remote, 'rev-parse', 'main'), headRefOid);
});

test('sync by PR recreates a missing worktree, merges the base and pushes before clearing the conflict label', t => {
  const {root, path, remote, git, ship, pr, doctor} = fixture(t);
  writeFileSync(join(path, 'feature'), 'local');
  ship();
  const previous = pr().headRefOid;
  git(root, 'worktree', 'remove', path);
  git(root, 'branch', '-D', 'task/add-file');
  writeFileSync(join(root, 'tracked'), 'upstream');
  writeFileSync(join(root, 'heading.md'), 'Heading\n=======\n');
  git(root, 'add', 'heading.md');
  git(root, 'commit', '-am', 'Advance main');
  git(root, 'push', 'origin', 'main');
  task(root, ['sync', '17'], {}, doctor);
  assert.equal(git(remote, 'rev-parse', 'task/add-file^1'), previous);
  assert.equal(git(remote, 'rev-parse', 'task/add-file^2'), git(remote, 'rev-parse', 'main'));
  assert.equal(git(remote, 'show', 'task/add-file:tracked'), 'upstream');
  assert.deepEqual(pr().labels, []);
});

test('sync by name reports all three blob ids, rejects staged markers and publishes the staged resolution', t => {
  const {root, path, remote, git, ship, pr, doctor} = fixture(t);
  const sync = () => task(root, ['sync', 'add-file'], {}, doctor);
  const base = git(root, 'rev-parse', 'HEAD:tracked');
  writeFileSync(join(path, 'tracked'), 'ours');
  ship();
  const ours = git(path, 'rev-parse', 'HEAD:tracked');
  writeFileSync(join(root, 'tracked'), 'theirs');
  git(root, 'commit', '-am', 'Advance main');
  git(root, 'push', 'origin', 'main');
  const theirs = git(root, 'rev-parse', 'HEAD:tracked');
  const previous = process.exitCode;
  try {
    const result = sync();
    assert.equal(process.exitCode, 2);
    assert.deepEqual('conflicts' in result && result.conflicts, [{path: 'tracked', base, ours, theirs}]);
  } finally {
    process.exitCode = previous;
  }
  git(path, 'add', 'tracked');
  assert.throws(sync, /Conflict markers remain in: tracked/);
  assert.equal(git(remote, 'rev-parse', 'task/add-file'), pr().headRefOid);
  assert.deepEqual(pr().labels, [{name: 'conflict'}]);
  writeFileSync(join(path, 'tracked'), 'resolved');
  git(path, 'add', 'tracked');
  sync();
  assert.equal(readFileSync(join(path, 'desktop/dist/renderer'), 'utf8'), 'resolved');
  assert.equal(git(remote, 'show', 'task/add-file:tracked'), 'resolved');
  assert.deepEqual(pr().labels, []);
});

test('verification and lint failures leave changes uncommitted and unpublished', t => {
  const {path, remote, git, ship} = fixture(t);
  const head = git(path, 'rev-parse', 'HEAD');
  writeFileSync(join(path, 'broken'), 'bad');
  assert.throws(() => ship(), /verify --affected/);
  rmSync(join(path, 'broken'));
  writeFileSync(join(path, 'bad-lint'), 'bad');
  assert.throws(() => ship(), /npm(?:\.cmd)? run lint/);
  assert.equal(git(path, 'rev-parse', 'HEAD'), head);
  assert.equal(git(remote, 'branch', '--list', 'task/add-file'), '');
});
