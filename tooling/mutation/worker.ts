import {existsSync, readFileSync} from 'node:fs';
import {join} from 'node:path';
import {git} from '../verification/discovery-git.ts';
import {candidates, language, policy} from './discover.ts';
import type {Budget, Progress} from './index.ts';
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

const [root, base, scratch, limits, deadline] = process.argv.slice(2);
const budget: Budget = JSON.parse(limits);
try {
  const ref = git(root, 'rev-parse', '--verify', '--end-of-options', `${base}^{commit}`).trim();
  const mergeBase = git(root, 'merge-base', ref, 'HEAD').trim();
  const prior = equivalents(git(root, 'ls-tree', mergeBase, '--', policy) ? git(root, 'show', `${mergeBase}:${policy}`) : '[]');
  const current = equivalents(existsSync(join(root, policy)) ? readFileSync(join(root, policy), 'utf8') : '[]');
  const untracked = new Set(git(root, 'ls-files', '--others', '--exclude-standard', '-z', '--', ':!desktop/node_modules').split('\0').filter(Boolean));
  const diff = git(root, 'diff', '-M', '--no-ext-diff', '--no-textconv', '--diff-filter=AMRT', '--name-status', '-z', mergeBase, '--').split('\0');
  const changes = new Map<string, string>();
  for (let i = 0; diff[i];) {
    const status = diff[i++];
    const old = status.startsWith('R') ? diff[i++] : '';
    const file = diff[i++];
    if (language(file) && status !== 'R100') changes.set(file, old);
  }
  for (const file of untracked) if (language(file)) changes.set(file, '');
  const {files, mutants} = candidates(root, mergeBase, changes, untracked, scratch);
  const keys = new Set(mutants.map(m => m.key));
  const state: Progress = {mergeBase, total: mutants.length, reasons: [], violations: [], results: [], files: []};
  for (const [key, reason] of current) {
    if (keys.has(key)) state.reasons.push([key, reason]);
    else if (prior.get(key) !== reason) state.violations.push(`${policy}: unused equivalent ${key}`);
  }
  const paths = [...git(root, 'ls-files', '-z').split('\0').filter(Boolean), ...untracked];
  exercise(root, join(scratch, 'repo'), paths, files, mutants, state, budget, Number(deadline));
  process.send!({...state, done: true});
} catch (error) {
  process.send!({error: error instanceof Error ? error.message : String(error)});
}
