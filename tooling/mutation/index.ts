import {fork, spawnSync} from 'node:child_process';
import {once} from 'node:events';
import {mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {policy} from './discover.ts';
import {replaceSource} from './run.ts';

export interface Budget {prMs: number; fileMs: number; prCount: number; fileCount: number}
export interface Attempt {key: string; file: string; line: number; check?: string}
export type Outcome = 'killed' | 'survived' | 'unviable' | 'unexercised' | 'inactive' | 'skipped' | 'timeout' | 'truncated';
export interface Result extends Attempt {status: Outcome; durationMs: number}
export interface FileReport {
  file: string; checks: string[]; total: number; sampled: number; viable: number; costMs: number; elapsedMs: number;
}
export interface Progress {
  mergeBase: string;
  total: number;
  reasons: [string, string][];
  violations: string[];
  results: Result[];
  files: FileReport[];
  baselines: [string, Outcome, number][];
  active?: {attempt: Attempt; since: number; deadline: number; phase: 'baseline' | 'mutant' | 'tail'};
  done?: boolean;
  error?: string;
}

const limits = {prMs: 120_000, fileMs: 45_000, prCount: 12, fileCount: 4};

export async function mutate(root: string, base: string, budget: Budget = limits) {
  const started = Date.now();
  const deadline = started + budget.prMs;
  const scratch = mkdtempSync(join(tmpdir(), 'omgui-mutation-'));
  let state: Progress = {mergeBase: '', total: 0, reasons: [], violations: [], results: [], files: [], baselines: []};
  async function run() {
    const child = fork(new URL('./worker.ts', import.meta.url), [root, base, scratch, JSON.stringify(budget), String(deadline)], {
      cwd: fileURLToPath(new URL('../../desktop/', import.meta.url)), execArgv: ['--import', 'tsx'], detached: process.platform !== 'win32',
      env: {...process.env, NODE_TEST_CONTEXT: undefined, TSX_TSCONFIG_PATH: fileURLToPath(new URL('../tsconfig.json', import.meta.url))},
    });
    function stop() {
      if (!child.pid || child.exitCode !== null || child.signalCode) return;
      if (process.platform === 'win32') spawnSync('taskkill', ['/pid', String(child.pid), '/t', '/f']);
      else {
        try {
          process.kill(-child.pid, 'SIGKILL');
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code !== 'ESRCH') throw error;
        }
      }
    }
    let expired = false;
    let interrupted = false;
    function interrupt() {
      if (interrupted) return;
      interrupted = true;
      stop();
    }
    let timer: NodeJS.Timeout;
    function arm(at: number) {
      clearTimeout(timer);
      timer = setTimeout(() => {expired = true; stop();}, Math.max(0, at - Date.now()));
    }
    arm(deadline);
    process.once('exit', stop);
    process.on('SIGINT', interrupt);
    process.on('SIGTERM', interrupt);
    try {
      child.on('message', (next: Progress) => {
        if (expired) return;
        state = next;
        arm(Math.min(deadline, next.active?.deadline ?? deadline));
      });
      const [code, signal] = await once(child, 'close');
      if (interrupted) throw new Error('Mutation run interrupted');
      if (state.error) throw new Error(state.error);
      if (!expired && (code !== 0 || !state.done)) throw new Error(`Mutation worker exited without a report: ${code ?? signal}`);
      return expired;
    } finally {
      clearTimeout(timer!);
      process.off('exit', stop);
      process.off('SIGINT', interrupt);
      process.off('SIGTERM', interrupt);
    }
  }
  try {
    let timeout = false;
    while (await run()) {
      timeout = true;
      const {active, results, files, violations} = state;
      if (!active) {
        violations.push('Mutation PR deadline exceeded');
        break;
      }
      const {attempt, since, phase} = active;
      const durationMs = Date.now() - since;
      const file = files.find(row => row.file === attempt.file)!;
      const status = phase === 'mutant' ? 'killed' : phase === 'tail' ? 'truncated' : 'timeout';
      results.push({...attempt, durationMs, status});
      file.elapsedMs += durationMs;
      if (status !== 'truncated') file.sampled++;
      if (status === 'killed') file.viable++;
      delete state.active;
      const exhausted = new Set(results.filter(row => row.status === 'timeout' || row.status === 'truncated').map(row => row.file));
      if (Date.now() >= deadline || files.reduce((sum, row) => sum + row.viable, 0) >= budget.prCount) break;
      if (!files.some(row => row !== file && !exhausted.has(row.file) && row.sampled < row.total && row.viable < budget.fileCount && row.elapsedMs < budget.fileMs)) break;
      replaceSource(join(scratch, 'repo', attempt.file), join(root, attempt.file));
      writeFileSync(join(scratch, 'resume.json'), JSON.stringify(state));
    }
    const {mergeBase, total, files, results, violations} = state;
    const reasons = new Map(state.reasons);
    const justified = [];
    let survivors = 0;
    for (const {key, status} of results) {
      const reason = reasons.get(key);
      if (status === 'survived') {
        survivors++;
        if (reason) justified.push({key, reason});
        else violations.push(`Survived: ${key}`);
        reasons.delete(key);
      } else if (status === 'killed' || status === 'unviable' || status === 'inactive') {
        if (reason) violations.push(`${policy}: unused equivalent ${key}`);
        reasons.delete(key);
      } else if (status === 'timeout') violations.push(`Baseline timed out (infrastructure failure): ${key}`);
      else if (status !== 'truncated') violations.push(`${status}: ${key}`);
    }
    for (const file of files) {
      if (file.sampled && !file.viable) violations.push(`No exercised mutations for ${file.file}`);
    }
    const sampled = files.reduce((sum, file) => sum + file.sampled, 0);
    const truncated = results.filter(row => row.status === 'truncated').length;
    const inactive = results.filter(row => row.status === 'inactive').length;
    const viable = files.reduce((sum, file) => sum + file.viable, 0);
    if (total && !viable) violations.push('No mutation evidence');
    const status = violations.length ? 'failed' : total ? 'passed' : 'no mutable changed lines';
    return {ok: !violations.length, status, base, mergeBase, total, sampled, truncated, inactive, viable, survivors, justified,
      evidence: viable ? 'exercised' : 'none', timeout, unsampled: total - sampled, pendingEquivalents: [...reasons.keys()],
      files, results, violations, budget, durationMs: Date.now() - started};
  } finally {
    rmSync(scratch, {recursive: true, force: true});
  }
}
