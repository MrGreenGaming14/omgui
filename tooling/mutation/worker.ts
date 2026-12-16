import {existsSync, readFileSync} from 'node:fs';
import {join} from 'node:path';
import {git} from '../verification/discovery-git.ts';
import {candidates, hash, language, policy} from './discover.ts';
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

function matchesScope(source: Buffer, digest: string, length: number, column: number, offset: number) {
  if (offset >= length || column + length > source.length) return false;
  for (let line = 0; line + column + length <= source.length;) {
    const next = source.indexOf(10, line);
    const start = line + column;
    if ((next === -1 || start < next) && hash(source.subarray(start, start + length)) === digest) return true;
    if (next === -1) break;
    line = next + 1;
  }
  return false;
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
  let policyChanged = untracked.has(policy);
  for (let i = 0; diff[i];) {
    const status = diff[i++];
    const old = status.startsWith('R') ? diff[i++] : '';
    const file = diff[i++];
    if (file === policy) policyChanged = true;
    if (language(file)) changes.set(file, old);
  }
  for (const file of untracked) if (language(file)) changes.set(file, '');
  const paths = [...git(root, 'ls-files', '-z').split('\0').filter(Boolean), ...untracked];
  const {files, mutants} = candidates(root, mergeBase, changes, untracked);
  const changedCount = mutants.length;
  const keys = new Set(mutants.map(m => m.key));
  const full = new Set<string>();
  const scheduled = new Set([...changes.keys()].map(language));
  const staticKeys = new Set<string>();
  for (const key of current.keys()) {
    if (!prior.has(key) || keys.has(key)) continue;
    const match = /^(.+):([0-9a-f]{64}):(\d+):(\d+):(\d+):/.exec(key);
    if (!match) continue;
    const [, file, digest, length, column, offset] = match;
    const kind = language(file);
    if (!kind || !paths.includes(file) || !existsSync(join(root, file))) continue;
    if (policyChanged || scheduled.has(kind)) full.add(file);
    else if (matchesScope(readFileSync(join(root, file)), digest, Number(length), Number(column), Number(offset))) staticKeys.add(key);
  }
  if (full.size) {
    const previous = candidates(root, mergeBase, new Map([...full].map(file => [file, ''])), untracked, full);
    for (const mutant of previous.mutants) {
      if (!prior.has(mutant.key) || !current.has(mutant.key) || keys.has(mutant.key)) continue;
      keys.add(mutant.key);
      mutants.push(mutant);
      files.set(mutant.file, previous.files.get(mutant.file)!);
    }
  }
  const resume = join(scratch, 'resume.json');
  const state: Progress = existsSync(resume) ? JSON.parse(readFileSync(resume, 'utf8')) :
    {mergeBase, total: mutants.length, reasons: [], violations: [], results: [], files: []};
  if (!state.files.length) {
    for (const [key, reason] of current) {
      if (keys.has(key)) state.reasons.push([key, reason]);
      else if (!staticKeys.has(key)) state.violations.push(`${policy}: unused equivalent ${key}`);
    }
  }
  exercise(root, join(scratch, 'repo'), paths, files, mutants, state, budget, Number(deadline), changedCount);
  process.send!({...state, done: true});
} catch (error) {
  process.send!({error: error instanceof Error ? error.message : String(error)});
}
