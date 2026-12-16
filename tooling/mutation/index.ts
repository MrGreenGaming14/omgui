import {existsSync, mkdtempSync, readFileSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {git} from '../verification/discovery-git.ts';
import {candidates, language, policy} from './discover.ts';
import {exercise} from './run.ts';

function equivalents(text: string) {
  const entries = JSON.parse(text);
  if (!Array.isArray(entries)) throw new Error(`${policy}: expected [{key, reason}]`);
  const result = new Map<string, string>();
  for (const entry of entries) {
    if (typeof entry?.key !== 'string' || !entry.key.trim() || result.has(entry.key) || typeof entry.reason !== 'string' || !entry.reason.trim()) {
      throw new Error(`${policy}: invalid or duplicate equivalent ${JSON.stringify(entry)}`);
    }
    result.set(entry.key, entry.reason.trim());
  }
  return result;
}

export function mutate(root: string, base: string) {
  const started = Date.now();
  const ref = git(root, 'rev-parse', '--verify', '--end-of-options', `${base}^{commit}`).trim();
  const mergeBase = git(root, 'merge-base', ref, 'HEAD').trim();
  const prior = equivalents(git(root, 'ls-tree', mergeBase, '--', policy) ? git(root, 'show', `${mergeBase}:${policy}`) : '[]');
  const current = equivalents(existsSync(join(root, policy)) ? readFileSync(join(root, policy), 'utf8') : '[]');
  const reasons = new Map([...current].filter(([key, reason]) => prior.get(key) !== reason));
  const untracked = new Set(git(root, 'ls-files', '--others', '--exclude-standard', '-z', '--', ':!desktop/node_modules').split('\0').filter(Boolean));
  const diff = git(root, 'diff', '--no-renames', '--no-ext-diff', '--no-textconv', '--diff-filter=AMT', '--name-only', '-z', mergeBase, '--');
  const changed = [...new Set([...diff.split('\0'), ...untracked])].filter(language);
  const scratch = mkdtempSync(join(tmpdir(), 'omgui-mutation-'));
  try {
    const {files, mutants} = candidates(root, mergeBase, changed, untracked, scratch);
    const paths = [...git(root, 'ls-files', '-z').split('\0').filter(Boolean), ...untracked];
    const report = exercise(root, join(scratch, 'repo'), paths, files, mutants);
    const survivors = report.results.filter(result => result.status === 'survived');
    const violations: string[] = [];
    const justified = [];
    for (const {key} of survivors) {
      const reason = reasons.get(key);
      if (reason) {
        justified.push({key, reason});
        reasons.delete(key);
      } else violations.push(`Survived: ${key}`);
    }
    for (const key of reasons.keys()) violations.push(`${policy}: unused equivalent ${key}`);
    return {ok: !violations.length, base, mergeBase, total: mutants.length, sampled: report.results.length,
      survivors: survivors.length, justified, ...report, violations, durationMs: Date.now() - started};
  } finally {
    rmSync(scratch, {recursive: true, force: true});
  }
}
