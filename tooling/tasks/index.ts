import {execFileSync} from 'node:child_process';
import {existsSync, readFileSync, realpathSync, writeFileSync} from 'node:fs';
import {dirname, join, relative, resolve} from 'node:path';
import {childEnvironment, npmPath} from '../doctor/index.ts';
import {checkMarkers, ensureReady, git, mergeBase} from './git.ts';
import {gh, pause, publish, pullRequest, resume, type Status, validate, view} from './pull-request.ts';

export const taskHelp = `task start <name> [--issue N] [--base <ref>] — provision ../omgui-tasks/<name> from origin/main or the given branch
    task ship [--rebase] [--draft] — verify, lint, commit all changes, push and open or update its PR; main merges are manual
    task sync <pr|url|name> — merge the PR base; on exit 2 resolve and stage conflicts, then rerun to verify and push
    task list — show local tasks, PRs and checks
    task done [name] — remove a merged task; on Windows run from the primary checkout with the task name`;

type Options = {base?: string; issue?: string; draft?: boolean; rebase?: boolean};
type Doctor = (root: string, options: {fix: boolean}) => {ok: boolean; env: Record<string, string>; tools: {name: string; path: string; ok: boolean; problem?: string | null}[]};
type Task = {name: string; branch: string; path: string; base: string; issue: number | null};

function metadata(path: string) {
  return join(git(path, 'rev-parse', '--absolute-git-dir'), 'omgui-task.json');
}

function provision(path: string, doctor: Doctor) {
  const report = doctor(path, {fix: true});
  if (!report.ok) {
    const problems = report.tools.filter(tool => !tool.ok).map(tool => `${tool.name}: ${tool.problem}`);
    throw new Error(`Run node tooling/omgui-dev.mjs doctor --fix in ${path}: ${problems.join('; ')}`);
  }
  return report;
}

function worktrees(root: string) {
  const [first, ...records] = git(root, 'worktree', 'list', '--porcelain', '-z').split('\0\0');
  const primary = realpathSync.native(first.split('\0', 1)[0].slice('worktree '.length));
  return {primary, directory: resolve(primary, '../omgui-tasks'), records};
}

function requireBranch(path: string, branch: string) {
  if (git(path, 'branch', '--show-current') !== branch) throw new Error(`Finish the current Git operation and switch back to ${branch}.`);
}

function checkBranch(root: string, branch: string) {
  if (!branch || branch.startsWith('-') || branch === 'HEAD') throw new Error(`Invalid branch: ${branch}`);
  git(root, 'check-ref-format', `refs/heads/${branch}`);
}

function start(root: string, name: string, options: Options, doctor: Doctor) {
  const base = `origin/${(options.base ?? 'main').replace(/^(refs\/remotes\/origin\/|refs\/heads\/|origin\/)/, '')}`;
  if (!/^[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(name)) throw new Error('Use a single task name with letters, digits, dots, underscores or hyphens.');
  if (!/^[a-zA-Z0-9][a-zA-Z0-9._/-]*$/.test(base)) throw new Error(`Invalid base branch: ${base}`);
  if (options.issue !== undefined && (!/^[1-9]\d*$/.test(options.issue) || !Number.isSafeInteger(Number(options.issue)))) {
    throw new Error('--issue requires a positive issue number.');
  }
  const path = join(worktrees(root).directory, name);
  const branch = `task/${name}`;
  const issue = options.issue ? Number(options.issue) : null;
  git(root, 'fetch', '--prune', 'origin');
  git(root, 'worktree', 'add', '--no-track', '-b', branch, path, `refs/remotes/${base}`);
  writeFileSync(metadata(path), JSON.stringify({name, branch, base, issue}), {flag: 'wx'});
  provision(path, doctor);
  return {ok: true, name, branch, path, base, issue};
}

function tasks(records: string[], directory: string): Task[] {
  if (!existsSync(directory)) return [];
  const home = realpathSync.native(directory);
  return records.flatMap(record => {
    const [location, , ref] = record.split('\0');
    if (ref !== 'detached' && !ref?.startsWith('branch refs/heads/')) return [];
    const locationPath = location.slice('worktree '.length);
    if (!existsSync(join(locationPath, '.git'))) return [];
    const path = realpathSync.native(locationPath);
    if (relative(home, dirname(path))) return [];
    const file = metadata(path);
    if (!existsSync(file)) return [];
    const {name, branch, base, issue} = JSON.parse(readFileSync(file, 'utf8'));
    if (ref !== 'detached' && ref !== `branch refs/heads/${branch}`) return [];
    return [{name, path, branch, base, issue}];
  });
}

function checks(path: string, base: string, doctor: Doctor) {
  const report = provision(path, doctor);
  const env = childEnvironment(report.env);
  const node = report.tools.find(tool => tool.name === 'nodeCI' && tool.ok)?.path;
  const npm = node && npmPath(node);
  if (!node || !npm) throw new Error('Requires CI Node with npm');
  execFileSync(node, ['tooling/omgui-dev.mjs', 'verify', '--affected', '--base', base], {
    cwd: path, env, stdio: ['ignore', 2, 2],
  });
  const shell = npm.endsWith('.cmd');
  execFileSync(shell ? `"${npm}"` : npm, ['run', 'lint'], {
    cwd: join(path, 'desktop'), env, stdio: ['ignore', 2, 2], shell,
  });
}

function exactRef(path: string, ref: string) {
  for (const line of git(path, 'for-each-ref', '--format=%(refname) %(objectname)', ref).split('\n')) {
    const [name, oid] = line.split(' ');
    if (name === ref) return oid;
  }
  return '';
}

function verifiedHead(path: string, branch: string, baseCommit: string, parent: string, action: string | ((head: string) => void), doctor: Doctor) {
  const run = (...args: string[]) => git(path, ...args);
  const tree = run('write-tree');
  function unchanged(head: string) {
    requireBranch(path, branch);
    if (run('rev-parse', 'HEAD') !== head || run('write-tree') !== tree ||
        run('diff', '--name-only', '-z') || run('ls-files', '--others', '--exclude-standard', '-z')) {
      throw new Error('The worktree, index or HEAD changed. Review the changes and verify again.');
    }
  }
  function commit(...args: string[]) {
    run('commit', ...args);
    const head = run('rev-parse', 'HEAD');
    const parents = typeof action === 'string' ? parent : `${parent} ${baseCommit}`;
    if (run('show', '-s', '--format=%T %P', head) !== `${tree} ${parents}`) {
      throw new Error('The commit does not match the verified tree and parents. Review it before shipping.');
    }
    unchanged(head);
    return head;
  }
  unchanged(parent);
  checkMarkers(path);
  let head = parent;
  if (typeof action !== 'string') {
    if (run('merge-base', baseCommit, parent) !== baseCommit) {
      if (run('rev-parse', 'MERGE_HEAD') !== baseCommit) throw new Error('The pending merge changed.');
      head = commit('--no-edit');
      action(head);
    } else if (tree !== run('rev-parse', `${parent}^{tree}`)) {
      throw new Error('Unexpected local changes during sync.');
    }
  }
  checks(path, baseCommit, doctor);
  unchanged(head);
  if (typeof action === 'string' && tree !== run('rev-parse', `${parent}^{tree}`)) return commit('-m', action);
  return head;
}

function push(path: string, branch: string, base: string, baseCommit: string, upstream: string, head: string,
  existing: Status | null) {
  const baseRef = `refs/heads/${base.slice(7)}`;
  const ref = `refs/heads/${branch}`;
  if (git(path, 'ls-remote', '--refs', 'origin', baseRef) !== `${baseCommit}\t${baseRef}`) {
    throw new Error('The remote base changed. Verify again before pushing.');
  }
  const current = existing ? view(path, existing.url) : pullRequest(path, branch);
  if (current) {
    validate(path, current, branch, base, upstream);
    pause(path, current);
    if (current.autoMerge || existing?.number !== current.number || existing.draft !== current.draft) {
      throw new Error('The PR changed during verification.');
    }
  }
  git(path, 'push', `--force-with-lease=${ref}:${upstream}`, 'origin', `${head}:${ref}`);
}

function ship(task: Task, options: Options, doctor: Doctor) {
  const {path, branch, name} = task;
  if (branch === 'main') throw new Error('Refusing to push directly to main.');
  const run = (...args: string[]) => git(path, ...args);
  ensureReady(path);
  requireBranch(path, branch);
  checkBranch(path, branch);
  const existing = pullRequest(path, branch);
  if (existing) pause(path, existing);
  const base = existing ? `origin/${existing.base}` : task.base;
  run('fetch', '--prune', 'origin');
  const baseCommit = run('rev-parse', '--verify', '--end-of-options', `refs/remotes/${base}^{commit}`);
  const upstream = exactRef(path, `refs/remotes/origin/${branch}`);
  const original = run('rev-parse', 'HEAD');
  const behind = run('merge-base', baseCommit, original) !== baseCommit;
  if (behind && !options.rebase) throw new Error(`Branch is behind ${base}. Run node tooling/omgui-dev.mjs task ship --rebase.`);
  const file = metadata(path);
  const previous = JSON.parse(readFileSync(file, 'utf8'));
  const state = {name, branch, base, issue: task.issue};
  const retry = previous.rebased?.upstream === upstream && previous.rebased.baseCommit && previous.rebased.baseCommit !== original &&
    run('merge-base', previous.rebased.baseCommit, original) === previous.rebased.baseCommit;
  if (upstream && !retry && run('merge-base', upstream, original) !== upstream) {
    throw new Error(`Integrate changes on origin/${branch} before shipping.`);
  }
  if (existing) validate(path, existing, branch, base, upstream);
  if (behind || !retry) writeFileSync(file, JSON.stringify(behind && upstream ? {...state, rebased: {upstream, baseCommit}} : state));
  if (behind) {
    run('rebase', '--autostash', baseCommit);
    ensureReady(path);
  }
  const parent = behind ? run('rev-parse', 'HEAD') : original;
  run('add', '--all', '--', '.');
  const head = verifiedHead(path, branch, baseCommit, parent, name.replace(/[-_]+/g, ' '), doctor);
  if (head === baseCommit) throw new Error(`No changes to ship against ${base}.`);
  const commits = run('log', '--reverse', '--format=%B%x00', `${baseCommit}..${head}`).split('\0').map(s => s.trim()).filter(Boolean);
  push(path, branch, base, baseCommit, upstream, head, existing);
  run('branch', '--set-upstream-to', `refs/remotes/origin/${branch}`, '--', branch);
  writeFileSync(file, JSON.stringify(state));
  return {ok: true, ...task, base, head, ...publish({...task, base}, existing, commits, Boolean(options.draft), head)};
}

function sync(root: string, target: string, local: Task[], directory: string, doctor: Doctor) {
  const url = /^https:\/\/[^/]+\/[^/]+\/[^/]+\/pull\/(\d+)\/?$/.exec(target);
  if (!url) checkBranch(root, target);
  const selector = /^\d+$/.test(target) || target.includes('/') ? target : local.find(item => item.name === target)?.branch ?? `task/${target}`;
  const pr = view(root, url?.[1] ?? selector);
  if (url && pr.url.toLowerCase() !== target.replace(/\/$/, '').toLowerCase()) throw new Error('Expected a PR from this repository.');
  const branch = pr.headRefName;
  checkBranch(root, branch);
  if (branch === 'main') throw new Error('Refusing to push directly to main.');
  if (pr.state !== 'OPEN' || pr.base === 'main' || pr.draft) pause(root, pr);
  const base = `origin/${pr.base}`;
  git(root, 'fetch', '--prune', 'origin');
  if (git(root, 'rev-parse', '--verify', `refs/remotes/origin/${branch}^{commit}`) !== pr.headRefOid) {
    throw new Error('The PR head changed during fetch. Run sync again.');
  }
  const existing = local.find(item => item.branch === branch);
  const name = existing?.name ?? (/^task\/[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(branch) ? branch.slice(5) : `pr-${pr.number}`);
  const path = existing?.path ?? join(directory, name);
  if (!existing) {
    if (exactRef(root, `refs/heads/${branch}`)) git(root, 'worktree', 'add', '--', path, branch);
    else git(root, 'worktree', 'add', '--track', '-b', branch, '--', path, `refs/remotes/origin/${branch}`);
    writeFileSync(metadata(path), JSON.stringify({name, branch, base, issue: null}), {flag: 'wx'});
  } else if (existing.base !== base) {
    const file = metadata(path);
    writeFileSync(file, JSON.stringify({...JSON.parse(readFileSync(file, 'utf8')), base}));
  }
  requireBranch(path, branch);
  const baseCommit = git(path, 'rev-parse', '--verify', `refs/remotes/${base}^{commit}`);
  const file = metadata(path);
  const state = JSON.parse(readFileSync(file, 'utf8'));
  const pending = state.sync;
  const retry = pending?.pr === pr.number && pending.head === git(path, 'rev-parse', 'HEAD') &&
    git(path, 'merge-base', pending.head, pr.headRefOid) === pr.headRefOid;
  const parent = retry ? pending.head : pr.headRefOid;
  const conflicts = mergeBase(path, parent, baseCommit);
  const result = {name, path, branch, base, pr: pr.url, conflicts};
  if (conflicts.length) {
    process.exitCode = 2;
    return {ok: false, ...result};
  }
  if (pr.base !== 'main' && !pr.draft) pause(path, pr);
  const autoMerge = pr.autoMerge || (retry && pending.base === base && pending.autoMerge);
  const head = verifiedHead(path, branch, baseCommit, parent, merged => {
    writeFileSync(file, JSON.stringify({...state, sync: {pr: pr.number, base, head: merged, autoMerge}}));
  }, doctor);
  push(path, branch, base, baseCommit, pr.headRefOid, head, pr);
  resume(path, pr.url, branch, base, head, autoMerge);
  if (pending || head !== parent) writeFileSync(file, JSON.stringify({name, branch, base, issue: state.issue}));
  if (pr.conflict) gh(path, 'edit', pr.url, '--remove-label', 'conflict');
  return {ok: true, ...result, head};
}

function done(current: string, checkout: string, task: Task) {
  const {name, path, branch} = task;
  requireBranch(path, branch);
  ensureReady(path);
  if (process.platform === 'win32' && !relative(path, current)) {
    throw new Error(`On Windows, close this worktree and run task done ${name} from the primary checkout.`);
  }
  const pr = pullRequest(path, branch);
  if (pr?.state !== 'MERGED' || pr.headRefOid !== git(path, 'rev-parse', 'HEAD')) {
    throw new Error(`Cannot remove ${branch}: the current commit has not been merged.`);
  }
  if (git(path, 'status', '--porcelain', '--untracked-files=all', '-z')) {
    throw new Error(`Cannot remove ${branch}: modified or untracked files remain.`);
  }
  const outputs = ['target', 'desktop/node_modules', 'desktop/dist', 'desktop/native/omgui_app.node',
    'desktop/native/omgui-bridge', 'desktop/native/omgui-bridge.exe', 'desktop/native/omgui-files'];
  const ignored = git(path, 'ls-files', '--others', '--ignored', '--exclude-standard', '-z', '--', '.',
    ...outputs.map(file => `:(exclude,top,literal)${file}`));
  if (ignored) throw new Error(`Cannot remove ${branch}: ignored files remain: ${ignored.split('\0').filter(Boolean).join(', ')}`);
  git(checkout, '-c', 'status.showUntrackedFiles=all', 'worktree', 'remove', path);
  git(checkout, 'branch', '-D', '--', branch);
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
  const {primary, directory, records} = worktrees(root);
  const local = tasks(records, directory);
  if (action === 'sync') return sync(root, name, local, directory, doctor);
  if (action === 'list') return {ok: true, tasks: local.map(item => ({...item, pr: pullRequest(item.path, item.branch)}))};
  const current = realpathSync.native(root);
  const item = local.find(item => name ? item.name === name : !relative(item.path, current));
  if (!item) throw new Error(name ? `Unknown task ${name}.` : 'Run this command inside a task worktree.');
  return action === 'done' ? done(current, primary, item) : ship(item, options, doctor);
}
