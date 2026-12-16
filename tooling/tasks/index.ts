import {spawnSync} from 'node:child_process';
import {existsSync, readFileSync, realpathSync, writeFileSync} from 'node:fs';
import {basename, dirname, join, resolve} from 'node:path';
import {ensureReady, git, mergeBase} from './git.ts';
import {gh, publish, pullRequest} from './pull-request.ts';

export const taskHelp = `task start <name> [--issue N] [--base <ref>] — provision ../omgui-tasks/<name> from origin/main or the given branch
    task ship [--rebase] [--draft] — verify, lint, commit all changes, push and open or update its PR; main merges are manual
    task sync <pr|name> — merge the PR base; on exit 2 resolve and stage conflicts, then rerun to verify and push
    task list — show local tasks, PRs and checks
    task done [name] — remove the current or named task after its PR merges`;

type Options = {base?: string; issue?: string; draft?: boolean; rebase?: boolean};
type Doctor = (root: string, options: {fix: boolean}) => {ok: boolean; env: NodeJS.ProcessEnv; tools: {name: string; ok: boolean; problem?: string | null}[]};
type Task = {name: string; branch: string; path: string; base: string; issue: number | null};

function metadata(path: string) {
  return join(git(path, 'rev-parse', '--absolute-git-dir'), 'omgui-task.json');
}

function provision(path: string, doctor: Doctor, fix: boolean) {
  const report = doctor(path, {fix});
  if (!report.ok) {
    const problems = report.tools.filter(tool => !tool.ok).map(tool => `${tool.name}: ${tool.problem}`);
    throw new Error(`Run omgui-dev doctor --fix in ${path}: ${problems.join('; ')}`);
  }
  return {...process.env, ...report.env};
}

function start(root: string, name: string, options: Options, doctor: Doctor) {
  const base = options.base ?? 'origin/main';
  if (!/^[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(name)) throw new Error('Use a single task name with letters, digits, dots, underscores or hyphens.');
  if (!/^[a-zA-Z0-9][a-zA-Z0-9._/-]*$/.test(base)) throw new Error(`Invalid base branch: ${base}`);
  if (options.issue !== undefined && (!/^[1-9]\d*$/.test(options.issue) || !Number.isSafeInteger(Number(options.issue)))) {
    throw new Error('--issue requires a positive issue number.');
  }
  const path = resolve(root, '../omgui-tasks', name);
  const branch = `task/${name}`;
  const issue = options.issue ? Number(options.issue) : null;
  git(root, 'fetch', '--prune', 'origin');
  git(root, 'worktree', 'add', '--no-track', '-b', branch, path, base);
  writeFileSync(metadata(path), JSON.stringify({name, branch, base, issue}), {flag: 'wx'});
  provision(path, doctor, true);
  return {ok: true, name, branch, path, base, issue};
}

function tasks(root: string): Task[] {
  const records = git(root, 'worktree', 'list', '--porcelain', '-z').split('\0\0');
  return records.slice(1).flatMap(record => {
    const [location, , ref] = record.split('\0');
    if (!ref?.startsWith('branch refs/heads/')) return [];
    const path = resolve(location.slice('worktree '.length));
    if (basename(dirname(path)) !== 'omgui-tasks' || !existsSync(join(path, '.git'))) return [];
    const file = metadata(path);
    if (!existsSync(file)) return [];
    const {name, branch, base, issue} = JSON.parse(readFileSync(file, 'utf8'));
    if (ref !== `branch refs/heads/${branch}`) return [];
    return [{name, path, branch, base, issue}];
  });
}

function checks(path: string, base: string, env: NodeJS.ProcessEnv) {
  if (!/^[a-zA-Z0-9][a-zA-Z0-9._/-]*$/.test(base)) throw new Error(`Invalid base branch: ${base}`);
  const cwd = join(path, 'desktop');
  for (const args of [['omgui-dev', '--', 'verify', '--affected', '--base', base], ['lint']]) {
    const windows = process.platform === 'win32';
    const result = spawnSync(windows ? 'cmd.exe' : 'npm', [...windows ? ['/d', '/c', 'npm'] : [], 'run', ...args], {
      cwd, env, stdio: ['ignore', 2, 2],
    });
    if (result.error) throw result.error;
    if (result.status !== 0) throw new Error(`npm run ${args.join(' ')} failed.`);
  }
}

function ship(task: Task, options: Options, doctor: Doctor) {
  const {path, branch, name} = task;
  const run = (...args: string[]) => git(path, ...args);
  ensureReady(path);
  const existing = pullRequest(path, branch);
  const base = existing?.state === 'OPEN' ? `origin/${existing.base}` : task.base;
  if (existing?.state === 'OPEN' && existing.autoMerge && (existing.base === 'main' || options.draft)) {
    gh(path, 'edit', existing.url, '--remove-label', 'automerge');
  }
  run('fetch', '--prune', 'origin');
  const baseCommit = run('rev-parse', '--verify', '--end-of-options', `${base}^{commit}`);
  const behind = run('merge-base', baseCommit, 'HEAD') !== baseCommit;
  if (behind && !options.rebase) throw new Error(`Branch is behind ${base}. Run omgui-dev task ship --rebase.`);
  const upstream = run('for-each-ref', '--format=%(objectname)', `refs/remotes/origin/${branch}`);
  const file = metadata(path);
  const state = JSON.parse(readFileSync(file, 'utf8'));
  if (state.base !== base) {
    state.base = base;
    writeFileSync(file, JSON.stringify(state));
  }
  if (upstream && upstream !== state.rebasing && run('merge-base', upstream, 'HEAD') !== upstream) {
    throw new Error(`Integrate changes on origin/${branch} before shipping.`);
  }
  if (behind) {
    if (upstream) writeFileSync(file, JSON.stringify({...state, rebasing: upstream}));
    run('rebase', '--autostash', baseCommit);
    ensureReady(path);
  }
  checks(path, base, provision(path, doctor, false));
  run('add', '--all', '--', '.');
  if (run('diff', '--cached', '--name-only', '-z')) run('commit', '-m', name.replace(/[-_]+/g, ' '));
  const head = run('rev-parse', 'HEAD');
  if (head === baseCommit) throw new Error(`No changes to ship against ${base}.`);
  const commits = run('log', '--reverse', '--format=%B%x00', `${baseCommit}..HEAD`).split('\0').map(s => s.trim()).filter(Boolean);
  const lease = upstream && (behind || upstream === state.rebasing) ? [`--force-with-lease=refs/heads/${branch}:${upstream}`] : [];
  run('push', ...lease, '--set-upstream', 'origin', `HEAD:refs/heads/${branch}`);
  if (lease.length) writeFileSync(file, JSON.stringify({name, branch, base, issue: task.issue}));
  return {ok: true, ...task, base, head, ...publish({...task, base}, existing, commits, Boolean(options.draft))};
}

function sync(root: string, target: string, local: Task[], doctor: Doctor) {
  const selector = /^\d+$/.test(target) || target.includes('/') ? target : local.find(item => item.name === target)?.branch ?? `task/${target}`;
  const fields = 'number,url,state,isCrossRepository,headRefName,headRefOid,baseRefName,isDraft,labels';
  const pr = JSON.parse(gh(root, 'view', selector, '--json', fields));
  if (pr.state !== 'OPEN' || pr.isCrossRepository) throw new Error('Sync requires an open PR from this repository.');
  const branch: string = pr.headRefName;
  const base = `origin/${pr.baseRefName}`;
  const labels = pr.labels.map((label: {name: string}) => label.name);
  if ((pr.baseRefName === 'main' || pr.isDraft) && labels.includes('automerge')) gh(root, 'edit', pr.url, '--remove-label', 'automerge');
  git(root, 'fetch', '--prune', 'origin');
  if (git(root, 'rev-parse', '--verify', `refs/remotes/origin/${branch}^{commit}`) !== pr.headRefOid) {
    throw new Error('The PR head changed during fetch. Run sync again.');
  }
  const existing = local.find(item => item.branch === branch);
  const name = existing?.name ?? (/^task\/[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(branch) ? branch.slice(5) : `pr-${pr.number}`);
  const path = existing?.path ?? resolve(root, '../omgui-tasks', name);
  if (!existing) {
    const found = git(root, 'for-each-ref', '--format=%(refname)', `refs/heads/${branch}`).split('\n').includes(`refs/heads/${branch}`);
    if (found) git(root, 'worktree', 'add', path, branch);
    else git(root, 'worktree', 'add', '--track', '-b', branch, path, `origin/${branch}`);
    writeFileSync(metadata(path), JSON.stringify({name, branch, base, issue: null}), {flag: 'wx'});
  } else if (existing.base !== base) {
    const file = metadata(path);
    writeFileSync(file, JSON.stringify({...JSON.parse(readFileSync(file, 'utf8')), base}));
  }
  const conflicts = mergeBase(path, pr.headRefOid, base);
  const result = {name, path, branch, base, pr: pr.url, conflicts};
  if (conflicts.length) {
    process.exitCode = 2;
    return {ok: false, ...result};
  }
  checks(path, base, provision(path, doctor, true));
  if (git(path, 'status', '--porcelain', '-z')) throw new Error('Checks changed the worktree. Review the changes before pushing.');
  const head = git(path, 'rev-parse', 'HEAD');
  git(path, 'push', 'origin', `HEAD:refs/heads/${branch}`);
  if (labels.includes('conflict')) gh(path, 'edit', pr.url, '--remove-label', 'conflict');
  return {ok: true, ...result, head};
}

function done(root: string, task: Task) {
  const {name, path, branch} = task;
  const pr = pullRequest(path, branch);
  if (pr?.state !== 'MERGED' || pr.headRefOid !== git(path, 'rev-parse', 'HEAD')) {
    throw new Error(`Cannot remove ${branch}: the current commit has not been merged.`);
  }
  const primary = git(root, 'worktree', 'list', '--porcelain', '-z').split('\0', 1)[0].slice('worktree '.length);
  git(primary, 'worktree', 'remove', path);
  git(primary, 'branch', '-D', '--', branch);
  return {ok: true, name, branch, path};
}

export function task(root: string, [action, name, ...extra]: string[], options: Options, doctor: Doctor) {
  const allowed = action === 'start' ? ['base', 'issue'] : action === 'ship' ? ['draft', 'rebase'] : [];
  if (extra.length || Object.keys(options).some(key => key !== 'json' && !allowed.includes(key)) ||
      (action === 'start' || action === 'sync' ? !name : action !== 'done' && name !== undefined) || !['start', 'ship', 'sync', 'list', 'done'].includes(action)) {
    throw new Error(`Usage: ${taskHelp}`);
  }
  if (process.env.GIT_DIR || process.env.GIT_WORK_TREE || process.env.GIT_INDEX_FILE) throw new Error('Unset Git worktree and index overrides before using task.');
  if (action === 'start') return start(root, name, options, doctor);
  const local = tasks(root);
  if (action === 'sync') return sync(root, name, local, doctor);
  if (action === 'list') return {ok: true, tasks: local.map(item => ({...item, pr: pullRequest(item.path, item.branch)}))};
  const current = realpathSync(root);
  const item = local.find(item => name ? item.name === name : item.path === current);
  if (!item) throw new Error(name ? `Unknown task ${name}.` : 'Run this command inside a task worktree.');
  return action === 'done' ? done(root, item) : ship(item, options, doctor);
}
