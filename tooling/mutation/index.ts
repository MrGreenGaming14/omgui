import {fork, spawnSync} from 'node:child_process';
import {once} from 'node:events';
import {mkdtempSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {policy} from './discover.ts';

export interface Budget {prMs: number; fileMs: number; prCount: number; fileCount: number}
export interface Attempt {key: string; file: string; line: number}
export type Outcome = 'killed' | 'survived' | 'unviable' | 'unexercised' | 'skipped' | 'timeout';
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
  active?: {attempt: Attempt; since: number; deadline: number};
  done?: boolean;
  error?: string;
}

const limits = {prMs: 120_000, fileMs: 45_000, prCount: 12, fileCount: 4};

export async function mutate(root: string, base: string, budget: Budget = limits) {
  const started = Date.now();
  const deadline = started + budget.prMs;
  const scratch = mkdtempSync(join(tmpdir(), 'omgui-mutation-'));
  let state: Progress = {mergeBase: '', total: 0, reasons: [], violations: [], results: [], files: []};
  let timeout = false;
  try {
    const child = fork(new URL('./worker.ts', import.meta.url), [root, base, scratch, JSON.stringify(budget), String(deadline)], {
      cwd: fileURLToPath(new URL('../../desktop/', import.meta.url)), execArgv: ['--import', 'tsx'], detached: process.platform !== 'win32',
      env: {...process.env, NODE_TEST_CONTEXT: undefined, TSX_TSCONFIG_PATH: fileURLToPath(new URL('../tsconfig.json', import.meta.url))},
    });
    function stop() {
      if (!child.pid || child.exitCode !== null || child.signalCode) return;
      if (process.platform === 'win32') spawnSync('taskkill', ['/pid', String(child.pid), '/t', '/f']);
      else process.kill(-child.pid, 'SIGKILL');
    }
    let timer: NodeJS.Timeout;
    function arm(at: number) {
      clearTimeout(timer);
      timer = setTimeout(() => {timeout = true; stop();}, Math.max(0, at - Date.now()));
    }
    arm(deadline);
    process.once('exit', stop);
    try {
      child.on('message', (next: Progress) => {
        state = next;
        arm(Math.min(deadline, next.active?.deadline ?? deadline));
      });
      const [code, signal] = await once(child, 'exit');
      if (state.error) throw new Error(state.error);
      if (!timeout && (code !== 0 || !state.done)) throw new Error(`Mutation worker exited without a report: ${code ?? signal}`);
    } finally {
      clearTimeout(timer!);
      process.off('exit', stop);
    }
    const {mergeBase, total, files, results, violations, active} = state;
    if (timeout && active) {
      const durationMs = Date.now() - active.since;
      results.push({...active.attempt, durationMs, status: 'timeout'});
      const file = files.find(row => row.file === active.attempt.file)!;
      file.elapsedMs += durationMs;
      file.sampled++;
    }
    const reasons = new Map(state.reasons);
    const justified = [];
    let survivors = 0;
    for (const {key, status} of results) {
      const reason = reasons.get(key);
      if (status === 'survived') {
        survivors++;
        if (reason) justified.push({key, reason});
        else violations.push(`Survived: ${key}`);
      } else if (reason && (status === 'killed' || status === 'unviable')) violations.push(`${policy}: unused equivalent ${key}`);
      if (status === 'survived' || status === 'killed' || status === 'unviable') reasons.delete(key);
    }
    const viable = files.reduce((sum, file) => sum + file.viable, 0);
    return {ok: !violations.length, base, mergeBase, total, sampled: results.length, viable, survivors, justified,
      evidence: viable ? 'exercised' : 'none', timeout, unsampled: total - results.length, pendingEquivalents: [...reasons.keys()],
      files, results, violations, budget, durationMs: Date.now() - started};
  } finally {
    rmSync(scratch, {recursive: true, force: true});
  }
}
