import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {delimiter, join} from 'node:path';
import {test, type TestContext} from 'node:test';
import {task} from './index.ts';

const request = 'auto' + 'MergeRequest';

const fakeGh = `
const fs = require('node:fs');
const [action, ...args] = process.argv.slice(2);
const value = flag => args[args.indexOf(flag) + 1];
const file = process.env.TASK_PR;
const pr = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : null;
const save = value => fs.writeFileSync(file, JSON.stringify(value));
const request = '${request}';
if (args.includes('--json') && !value('--json').split(',').includes(request)) throw Error('missing merge state');
if (action === 'list') console.log(JSON.stringify(pr && pr.branch === value('--head') ? [{...pr, headRefName: pr.branch, baseRefName: pr.base}] : []));
else if (action === 'view') {
  if (![pr.branch, String(pr.number), pr.url].includes(value('--'))) throw Error('not found');
  const ref = require('node:child_process').spawnSync('git', ['rev-parse', '--verify', 'refs/remotes/origin/' + pr.branch], {encoding:'utf8'});
  const headRefOid = ref.status === 0 ? ref.stdout.trim() : pr.headRefOid;
  const stale = pr.lag && headRefOid !== pr.headRefOid;
  if (stale) save({...pr, lag: pr.lag - 1});
  console.log(JSON.stringify({...pr, headRefOid: stale ? pr.headRefOid : headRefOid, headRefName: pr.branch, baseRefName: pr.base}));
} else if (action === 'merge') {
  if (args[0] !== pr.url || pr.state !== 'OPEN') throw Error('invalid merge target');
  if (args.includes('--disable-auto')) {
    if (!pr[request]) throw Error('not armed');
    save({...pr, [request]: null});
  } else {
    const head = require('node:child_process').execFileSync('git', ['rev-parse', 'origin/' + pr.branch], {encoding:'utf8'}).trim();
    if (pr.isDraft || pr[request] || !args.includes('--auto') || !args.includes('--merge') ||
        value('--match-head-commit') !== head) throw Error('invalid merge request');
    save({...pr, headRefOid: head, [request]: {mergeMethod: 'MERGE'}});
  }
} else if (action === 'create' || action === 'edit') {
  if ((action === 'create') === Boolean(pr)) throw Error('incorrect PR lifecycle');
  const headRefOid = require('node:child_process').execFileSync('git', ['rev-parse', 'HEAD'], {encoding:'utf8'}).trim();
  if (pr?.[request] || args.some(arg => arg.endsWith('-label'))) throw Error('unexpected PR edit');
  save({number: 17, url: 'https://example.test/org/repo/pull/17', state: 'OPEN', headRefOid, [request]: null, statusCheckRollup: [{conclusion:'SUCCESS'}, {state:'PENDING'}],
    branch: pr?.branch ?? value('--head'), isDraft: pr?.isDraft ?? args.includes('--draft'),
    base: args.includes('--base') ? value('--base') : pr.base, title: value('--title'), body: value('--body')});
  console.log('https://example.test/org/repo/pull/17');
} else if (action === 'ready') {
  if (pr[request]) throw Error('still armed');
  save({...pr, isDraft: args.includes('--undo')});
} else throw Error(action);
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
  writeFileSync(join(root, 'repo'), `
    require('node:assert/strict').deepEqual(process.argv.slice(2), ['view', '--json', 'defaultBranchRef', '--jq', '.defaultBranchRef.name']);
    console.log(process.env.TASK_DEFAULT);`);
  process.env.TASK_DEFAULT = 'main';
  writeFileSync(join(root, 'tracked'), 'initial');
  writeFileSync(join(root, 'desktop/package.json'), JSON.stringify({scripts: {lint: 'node lint.cjs'}}));
  writeFileSync(join(root, 'tooling/omgui-dev.mjs'), `
    import assert from 'node:assert/strict';
    import {existsSync, readFileSync} from 'node:fs';
    import {execFileSync} from 'node:child_process';
    const sha = execFileSync('git', ['rev-parse', process.env.TASK_BASE], {encoding:'utf8'}).trim();
    assert.deepEqual(process.argv.slice(2), ['verify', '--affected', '--base', sha]);
    assert.equal(execFileSync('git', ['merge-base', sha, 'HEAD'], {encoding:'utf8'}).trim(), sha);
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
    return {ok: existsSync(renderer), tools: [{name: 'nodeCI', path: process.execPath, ok: true}], env: {PROVISIONED: '1', PATH: process.env.PATH!}};
  };
  process.env.TASK_BASE = base.startsWith('origin/') ? base : `origin/${base}`;
  if (base !== 'origin/main') {
    const parent = process.env.TASK_BASE.slice(7);
    git(root, 'branch', parent);
    git(root, 'push', 'origin', parent);
  }
  task(root, ['start', 'add-file'], {issue: '234', base: base === 'origin/main' ? undefined : base}, doctor);
  const ship = (options = {}) => task(path, ['ship'], options, doctor);
  const done = () => task(root, ['done', 'add-file'], {}, doctor);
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
  assert.equal(pr()[request], null);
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
  assert.equal(pr()[request], null);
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
  if (process.platform === 'win32') {
    assert.throws(() => task(path, ['done'], {}, doctor), /primary checkout/);
    done();
  } else task(path, ['done'], {}, doctor);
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

test('ship uses npm alongside the provisioned Node instead of an inherited npm', t => {
  const {path, root, ship, remote, git} = fixture(t);
  const shadow = join(root, '..', process.platform === 'win32' ? 'npm.cmd' : 'npm');
  writeFileSync(shadow, process.platform === 'win32' ? '@exit /b 1\r\n' : '#!/bin/sh\nexit 1\n', {mode: 0o755});
  writeFileSync(join(path, 'feature'), 'change');
  ship();
  assert.equal(git(remote, 'show', 'task/add-file:feature'), 'change');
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

test('stacked PRs enable native auto-merge until retargeted to the default branch', t => {
  const {path, ship, file, pr} = fixture(t, 'origin/task/parent');
  writeFileSync(join(path, 'feature'), 'change');
  const ready = ship();
  assert.equal('merge' in ready && ready.merge, 'auto');
  assert.equal(pr().base, 'task/parent');
  assert.equal(pr()[request].mergeMethod, 'MERGE');
  writeFileSync(file, JSON.stringify({...pr(), base: 'main'}));
  process.env.TASK_BASE = 'origin/main';
  const updated = ship();
  assert.equal('merge' in updated && updated.merge, 'manual');
  assert.equal(pr().base, 'main');
  assert.equal(pr()[request], null);
});

test('the default branch stays manual even when not named main', t => {
  const {path, ship, pr} = fixture(t, 'origin/trunk');
  process.env.TASK_DEFAULT = 'trunk';
  writeFileSync(join(path, 'feature'), 'change');
  const result = ship();
  assert.equal('merge' in result && result.merge, 'manual');
  assert.equal(pr()[request], null);
});

test('draft conversion disables native auto-merge on a stacked PR', t => {
  const {path, ship, pr} = fixture(t, 'origin/task/parent');
  writeFileSync(join(path, 'feature'), 'change');
  ship();
  assert.equal(pr()[request].mergeMethod, 'MERGE');
  const result = ship({draft: true});
  assert.equal('merge' in result && result.merge, 'draft');
  assert.equal(pr().isDraft, true);
  assert.equal(pr()[request], null);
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
  git(path, 'rm', '-f', 'broken');
  writeFileSync(join(path, 'fix'), 'repaired');
  git(path, 'add', 'fix');
  git(path, 'commit', '-m', 'Repair failed check');
  ship({draft: true});
  assert.equal(git(remote, 'show', 'task/add-file:fix'), 'repaired');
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

test('ship resumes a published task after resolving and continuing a rebase', t => {
  const {root, path, git, ship, remote} = fixture(t);
  writeFileSync(join(path, 'tracked'), 'local');
  ship();
  writeFileSync(join(root, 'tracked'), 'upstream');
  git(root, 'commit', '-am', 'Advance main');
  git(root, 'push', 'origin', 'main');
  assert.throws(() => ship({rebase: true}), /rebase/);
  writeFileSync(join(path, 'tracked'), 'combined');
  git(path, 'add', 'tracked');
  git(path, '-c', 'core.editor=true', 'rebase', '--continue');
  ship();
  assert.equal(git(remote, 'show', 'task/add-file:tracked'), 'combined');
  assert.equal(git(remote, 'rev-parse', 'task/add-file^'), git(remote, 'rev-parse', 'main'));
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
  writeFileSync(file, JSON.stringify({number: 17, headRefOid, branch: 'main', base: 'maintenance', state: 'OPEN'}));
  assert.throws(() => task(root, ['sync', '17'], {}, doctor), /Refusing to push directly to main/);
  assert.equal(git(remote, 'rev-parse', 'main'), headRefOid);
});

test('sync by PR recreates a missing worktree and pushes the merged base without arming the default branch', t => {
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
  assert.equal(pr()[request], null);
});

test('sync accepts a local PR URL and waits for GitHub to report the pushed merge', t => {
  const {root, path, git, ship, pr, file, doctor, remote} = fixture(t);
  writeFileSync(join(path, 'feature'), 'change');
  ship();
  const url = pr().url;
  writeFileSync(file, JSON.stringify({...pr(), lag: 1}));
  writeFileSync(join(root, 'tracked'), 'upstream');
  git(root, 'commit', '-am', 'Advance main');
  git(root, 'push', 'origin', 'main');
  assert.throws(() => task(root, ['sync', url.replace('/org/', '/another/')], {}, doctor), /from this repository/);
  task(root, ['sync', url], {}, doctor);
  assert.equal(pr().lag, 0);
  assert.equal(pr()[request], null);
  assert.equal(git(remote, 'show', 'task/add-file:tracked'), 'upstream');
});

test('sync retries only the unchanged local merge after a push failure', t => {
  const {root, path, git, ship, pr, doctor, remote} = fixture(t);
  process.env.TASK_DEFAULT = 'trunk';
  const sync = () => task(root, ['sync', '17'], {}, doctor);
  writeFileSync(join(path, 'feature'), 'change');
  ship();
  const old = pr().headRefOid;
  writeFileSync(join(root, 'tracked'), 'upstream');
  git(root, 'commit', '-am', 'Advance main');
  git(root, 'push', 'origin', 'main');
  git(root, 'remote', 'set-url', '--push', 'origin', join(root, 'missing'));
  assert.throws(sync, /git push/);
  const merge = git(path, 'rev-parse', 'HEAD');
  assert.equal(git(path, 'rev-parse', 'HEAD^1'), old);
  git(root, 'remote', 'set-url', '--push', 'origin', remote);
  writeFileSync(join(path, 'feature'), 'unverified');
  assert.throws(sync, /clean worktree/);
  git(path, 'commit', '-am', 'Unpublished change');
  assert.throws(sync, /cannot publish local commits/);
  assert.equal(git(remote, 'rev-parse', 'task/add-file'), old);
  git(path, 'reset', '--keep', merge);
  sync();
  assert.equal(git(remote, 'rev-parse', 'task/add-file'), merge);
  assert.equal(pr()[request].mergeMethod, 'MERGE');
});

test('sync rechecks the pending merge against a retargeted and advanced base', t => {
  const {root, path, git, ship, pr, file, doctor, remote} = fixture(t, 'task/parent');
  writeFileSync(join(path, 'feature'), 'change');
  ship();
  writeFileSync(join(root, 'tracked'), 'parent');
  git(root, 'commit', '-am', 'Advance parent');
  git(root, 'push', 'origin', 'HEAD:refs/heads/task/parent');
  assert.throws(() => task(root, ['sync', '17'], {}, (cwd, options) => {
    writeFileSync(file, JSON.stringify({...pr(), base: 'main'}));
    return doctor(cwd, options);
  }), /base changed/);
  const pending = git(path, 'rev-parse', 'HEAD');
  writeFileSync(join(root, 'tracked'), 'main');
  git(root, 'commit', '-am', 'Advance main');
  git(root, 'push', 'origin', 'main');
  process.env.TASK_BASE = 'origin/main';
  task(root, ['sync', '17'], {}, doctor);
  assert.equal(git(remote, 'rev-parse', 'task/add-file^1'), pending);
  assert.equal(git(remote, 'rev-parse', 'task/add-file^2'), git(remote, 'rev-parse', 'main'));
  assert.equal(pr()[request], null);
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
  writeFileSync(join(path, 'tracked'), 'resolved');
  git(path, 'add', 'tracked');
  sync();
  assert.equal(readFileSync(join(path, 'desktop/dist/renderer'), 'utf8'), 'resolved');
  assert.equal(git(remote, 'show', 'task/add-file:tracked'), 'resolved');
  assert.equal(pr()[request], null);
});

test('a descendant remote ref is not treated as a published task branch', t => {
  const {root, path, git, ship} = fixture(t);
  writeFileSync(join(root, 'tracked'), 'other branch');
  git(root, 'commit', '-am', 'Independent change');
  git(root, 'push', 'origin', 'HEAD:refs/heads/task/add-file/child');
  writeFileSync(join(path, 'broken'), 'bad');
  assert.throws(() => ship(), /verify --affected/);
});

test('ship rejects a remote base that advanced while verifying the pinned commit', t => {
  const {root, path, git, doctor, remote} = fixture(t);
  writeFileSync(join(path, 'feature'), 'first');
  assert.throws(() => task(path, ['ship'], {}, (cwd, options) => {
    const report = doctor(cwd, options);
    writeFileSync(join(root, 'tracked'), 'base');
    git(root, 'commit', '-am', 'Advance base');
    git(root, 'push', 'origin', 'main');
    return {...report, env: {...report.env, TASK_BASE: git(root, 'rev-parse', 'HEAD^')}};
  }), /remote base changed/);
  assert.equal(git(remote, 'branch', '--list', 'task/add-file'), '');
});

test('ship refuses concurrent edits, index changes, new files and commit-hook rewrites', t => {
  const {path, root, remote, git, doctor, ship} = fixture(t);
  const parent = git(path, 'rev-parse', 'HEAD');
  writeFileSync(join(path, 'feature'), 'expected');
  for (const change of [
    () => writeFileSync(join(path, 'feature'), 'later'),
    () => writeFileSync(join(path, 'new'), 'unverified'),
    () => {
      writeFileSync(join(path, 'feature'), 'staged');
      git(path, 'add', 'feature');
    },
  ]) {
    assert.throws(() => task(path, ['ship'], {}, (cwd, options) => {
      change();
      return doctor(cwd, options);
    }), /worktree, index or HEAD changed/);
    assert.equal(git(path, 'rev-parse', 'HEAD'), parent);
  }
  writeFileSync(join(root, '.git/hooks/pre-commit'), '#!/bin/sh\necho injected > feature\ngit add feature\n', {mode: 0o755});
  assert.throws(() => ship(), /verified tree/);
  assert.equal(git(remote, 'branch', '--list', 'task/add-file'), '');
});

test('ship disarms auto-merge and refuses a retargeted or closed PR before pushing', t => {
  const {path, remote, git, doctor, ship, file, pr} = fixture(t, 'task/parent');
  writeFileSync(join(path, 'feature'), 'first');
  ship();
  const before = pr();
  for (const update of [{base: 'task/other'}, {base: 'main'}, {state: 'CLOSED'}]) {
    writeFileSync(file, JSON.stringify(before));
    writeFileSync(join(path, 'feature'), JSON.stringify(update));
    assert.throws(() => task(path, ['ship'], {}, (cwd, options) => {
      assert.equal(pr()[request], null);
      writeFileSync(file, JSON.stringify({...pr(), ...update}));
      return doctor(cwd, options);
    }), /base changed|closed or merged/);
    assert.equal(pr()[request], null);
    assert.equal(git(remote, 'rev-parse', 'task/add-file'), before.headRefOid);
  }
  assert.throws(() => ship(), /closed or merged/);
});

for (const action of ['ship', 'sync']) {
  test(`${action} cannot recreate a branch deleted during checks`, t => {
    const {path, root, remote, git, doctor, ship} = fixture(t);
    writeFileSync(join(path, 'feature'), 'first');
    ship();
    if (action === 'ship') writeFileSync(join(path, 'feature'), 'second');
    else {
      writeFileSync(join(root, 'tracked'), 'base');
      git(root, 'commit', '-am', 'Advance base');
      git(root, 'push', 'origin', 'main');
    }
    assert.throws(() => task(path, action === 'ship' ? ['ship'] : ['sync', '17'], {}, (cwd, options) => {
      git(remote, 'branch', '-D', 'task/add-file');
      return doctor(cwd, options);
    }), /stale info|rejected/i);
    assert.equal(git(remote, 'branch', '--list', 'task/add-file'), '');
  });
}

test('sync rejects option-like selectors, unsafe head names and unpushed local commits', t => {
  const {root, path, git, doctor, ship, pr, file, remote} = fixture(t);
  const sync = () => task(root, ['sync', '17'], {}, doctor);
  assert.throws(() => task(root, ['sync', '--repo=attacker/repo'], {}, doctor), /Invalid branch/);
  writeFileSync(join(path, 'feature'), 'first');
  ship();
  const before = pr();
  writeFileSync(file, JSON.stringify({...before, branch: '--detach'}));
  assert.throws(sync, /Invalid branch/);
  writeFileSync(file, JSON.stringify(before));
  writeFileSync(join(path, 'feature'), 'local only');
  git(path, 'commit', '-am', 'WIP');
  assert.throws(sync, /cannot publish local commits/);
  assert.equal(git(remote, 'rev-parse', 'task/add-file'), before.headRefOid);
});

test('sync guards the checked commit from concurrent commits and PR retargeting', t => {
  const {root, path, git, doctor, ship, pr, file, remote} = fixture(t, 'task/parent');
  writeFileSync(join(path, 'feature'), 'first');
  ship();
  const before = pr();
  assert.throws(() => task(root, ['sync', '17'], {}, (cwd, options) => {
    writeFileSync(file, JSON.stringify({...before, base: 'main'}));
    return doctor(cwd, options);
  }), /base changed/);
  assert.equal(pr()[request], null);
  writeFileSync(file, JSON.stringify(before));
  assert.throws(() => task(root, ['sync', '17'], {}, (cwd, options) => {
    git(cwd, 'commit', '--allow-empty', '-m', 'WIP');
    return doctor(cwd, options);
  }), /HEAD changed/);
  assert.equal(git(remote, 'rev-parse', 'task/add-file'), before.headRefOid);
});

test('a conflicted rebase stays visible and aborting it never authorizes a divergent push', t => {
  const {root, path, git, doctor, ship, remote, pr} = fixture(t);
  writeFileSync(join(path, 'tracked'), 'local');
  ship();
  writeFileSync(join(root, 'tracked'), 'upstream');
  git(root, 'commit', '-am', 'Advance main');
  git(root, 'push', 'origin', 'main');
  assert.throws(() => ship({rebase: true}), /rebase/);
  const list = task(root, ['list'], {}, doctor);
  assert.equal('tasks' in list && list.tasks[0].name, 'add-file');
  assert.throws(() => ship(), /conflicts/);
  assert.throws(() => task(root, ['sync', '17'], {}, doctor), /current Git operation/);
  git(path, 'rebase', '--abort');
  git(path, 'reset', '--keep', 'origin/main');
  writeFileSync(join(path, 'tracked'), 'divergent');
  assert.throws(() => ship(), /Integrate changes/);
  assert.equal(git(remote, 'rev-parse', 'task/add-file'), pr().headRefOid);
});

test('task paths use the primary checkout even from a symlink to a task', t => {
  const {root, path, doctor} = fixture(t);
  const alias = join(root, 'alias');
  symlinkSync(path, alias, 'junction');
  task(alias, ['start', 'second'], {}, doctor);
  assert.equal(existsSync(join(path, '..', 'second', 'tracked')), true);
  writeFileSync(join(path, 'feature'), 'first');
  const result = task(alias, ['ship'], {}, doctor);
  assert.equal('branch' in result && result.branch, 'task/add-file');
});

test('verification and lint failures leave changes uncommitted and unpublished', t => {
  const {path, remote, git, ship} = fixture(t);
  const head = git(path, 'rev-parse', 'HEAD');
  writeFileSync(join(path, 'broken'), 'bad');
  assert.throws(() => ship(), /verify --affected/);
  rmSync(join(path, 'broken'));
  writeFileSync(join(path, 'bad-lint'), 'bad');
  assert.throws(() => ship(), /npm(?:\.exe|\.cmd)?"? run lint/);
  assert.equal(git(path, 'rev-parse', 'HEAD'), head);
  assert.equal(git(remote, 'branch', '--list', 'task/add-file'), '');
});
