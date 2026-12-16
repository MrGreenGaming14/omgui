import {execFileSync, spawnSync} from 'node:child_process';
import {existsSync} from 'node:fs';
import {join} from 'node:path';

export function git(cwd: string, ...args: string[]) {
  return execFileSync('git', args, {cwd, encoding: 'utf8', stdio: 'pipe', maxBuffer: 32 * 1024 * 1024}).trimEnd();
}

export function ensureReady(path: string) {
  if (git(path, 'ls-files', '--unmerged')) throw new Error('Resolve worktree conflicts before shipping.');
  const dir = git(path, 'rev-parse', '--absolute-git-dir');
  if (['rebase-merge', 'rebase-apply', 'MERGE_HEAD', 'CHERRY_PICK_HEAD', 'REVERT_HEAD'].some(file => existsSync(join(dir, file)))) {
    throw new Error('Finish the current Git operation before shipping.');
  }
}

type Conflict = {path: string; base: string | null; ours: string | null; theirs: string | null};

function unmerged(path: string) {
  const conflicts = new Map<string, Conflict>();
  const stages = ['base', 'ours', 'theirs'] as const;
  for (const entry of git(path, 'ls-files', '--unmerged', '-z').split('\0')) {
    if (!entry) continue;
    const tab = entry.indexOf('\t');
    const [, oid, stage] = entry.slice(0, tab).split(' ');
    const file = entry.slice(tab + 1);
    const conflict: Conflict = conflicts.get(file) ?? {path: file, base: null, ours: null, theirs: null};
    conflict[stages[Number(stage) - 1]] = oid;
    conflicts.set(file, conflict);
  }
  return [...conflicts.values()];
}

export function checkMarkers(cwd: string) {
  const markers = '^([<]{7,}|[|]{7,}|[>]{7,})([[:space:]]|$)';
  const result = spawnSync('git', ['grep', '--cached', '-IlzE', markers, '--'], {cwd, encoding: 'utf8'});
  if (result.error) throw result.error;
  if (result.status === 0) throw new Error(`Conflict markers remain in: ${result.stdout.split('\0').filter(Boolean).join(', ')}`);
  if (result.status !== 1) throw new Error(`Cannot check for conflict markers: ${result.stderr}`);
}

export function mergeBase(path: string, upstream: string, target: string) {
  const run = (...args: string[]) => git(path, ...args);
  const mergeHead = join(run('rev-parse', '--absolute-git-dir'), 'MERGE_HEAD');
  if (existsSync(mergeHead)) {
    const pending = run('rev-parse', 'MERGE_HEAD');
    if (pending !== target) throw new Error('The merge base changed. Finish or abort the current merge before syncing again.');
    if (run('rev-parse', 'HEAD') !== upstream) throw new Error('The PR head changed during conflict resolution.');
    const conflicts = unmerged(path);
    if (conflicts.length) return conflicts;
    if (run('diff', '--name-only', '-z') || run('ls-files', '--others', '--exclude-standard', '-z')) {
      throw new Error('Stage all resolved files before continuing the merge.');
    }
    return [];
  }
  ensureReady(path);
  if (run('status', '--porcelain', '--untracked-files=all', '-z')) throw new Error('Sync requires a clean worktree.');
  if (run('merge-base', 'HEAD', upstream) !== run('rev-parse', 'HEAD')) {
    throw new Error('Sync cannot publish local commits. Integrate and ship them first.');
  }
  run('merge', '--ff-only', upstream);
  if (run('rev-parse', 'HEAD') !== upstream) throw new Error('Local head changed during sync.');
  if (run('merge-base', target, upstream) !== target) {
    try {
      run('-c', 'rerere.enabled=false', 'merge', '--no-ff', '--no-commit', target);
    } catch (error) {
      const conflicts = unmerged(path);
      if (conflicts.length) return conflicts;
      throw error;
    }
  }
  return [];
}
