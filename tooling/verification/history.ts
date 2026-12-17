import {execFileSync, spawnSync} from 'node:child_process';
import {existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync} from 'node:fs';
import {homedir} from 'node:os';
import {join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {parseArgs} from 'node:util';
import {validMetric} from '../driver/metric.mjs';
import type {Metric} from '../driver/metric.mjs';
import type {Result} from './run.ts';

type Sample = Pick<Result, 'id' | 'platform' | 'status' | 'durationMs' | 'metrics'> & {inputKey: string; sha: string};
type Run = {id: number; attempt: number; main: boolean; results: Sample[]};
type Evidence = {run: number; attempt: number; sha: string; inputKey: string};
type Pair = {passed?: Evidence; failed?: Evidence};
type Series = Pick<Metric, 'name' | 'unit' | 'budget'> & {values: number[]};

function distribution(values: number[]) {
  values.sort((a, b) => a - b);
  const percentile = (p: number) => values[Math.ceil(values.length * p / 100) - 1];
  return {count: values.length, p50: percentile(50), p95: percentile(95), p99: percentile(99), max: values[values.length - 1]};
}

function sameAttempt(pair: Pair) {
  return pair.passed?.run === pair.failed?.run && pair.passed?.attempt === pair.failed?.attempt;
}

function groups(runs: Run[], check?: string) {
  const groups = new Map<string, {
    id: string; platform: string; passed: number; failed: number; durations: number[];
    outcomes: Map<string, Pair>; metrics: Map<string, Series>;
  }>();
  for (const run of runs) for (const result of run.results) {
    const {id, platform, status, durationMs, inputKey, sha} = result;
    if ((check && check !== id) || status === 'skipped') continue;
    const key = `${platform}:${id}`;
    let group = groups.get(key);
    if (!group) {
      group = {id, platform, passed: 0, failed: 0, durations: [], outcomes: new Map(), metrics: new Map()};
      groups.set(key, group);
    }
    group[status]++;
    group.durations.push(durationMs);
    if (inputKey) {
      const pair = group.outcomes.get(inputKey) ?? {};
      if (!pair[status] || sameAttempt(pair)) {
        pair[status] = {run: run.id, attempt: run.attempt, sha, inputKey};
      }
      group.outcomes.set(inputKey, pair);
    }
    for (const {name, value, unit, budget} of result.metrics) {
      const key = JSON.stringify([name, unit, budget]);
      let series = group.metrics.get(key);
      if (!series) {
        series = {name, unit, budget, values: []};
        group.metrics.set(key, series);
      }
      series.values.push(value);
    }
  }
  return groups;
}

function flakes(outcomes: Map<string, Pair>) {
  return [...outcomes.values()].filter((pair): pair is Required<Pair> =>
    !!pair.passed && !!pair.failed && !sameAttempt(pair));
}

export function summarize(runs: Run[], check?: string, suggest = false, main = true) {
  return [...groups(runs.filter(run => run.main === main), check).values()].map(({id, platform, passed, failed, durations, outcomes, metrics}) => {
    const evidence = flakes(outcomes);
    return {id, platform, passed, failed, flaky: evidence.length > 0, evidence, durationMs: distribution(durations),
      metrics: [...metrics.values()].map(({name, unit, budget, values}) => {
        const stats = distribution(values);
        const limit = budget && ('lt' in budget ? budget.lt : budget.lte);
        return {name, unit, ...stats, budget, margin: limit === undefined ? undefined : limit - stats.max,
          suggestedBudget: suggest ? stats.p99 * 1.2 : undefined};
      })};
  }).sort((a, b) => a.id.localeCompare(b.id) || a.platform.localeCompare(b.platform));
}

export function summary(runs: Run[], current: Sample[], repository: string, retries: Run[] = []) {
  const lines = ['### Verification history', ''];
  const safe = (s: string) => s.replace(/[^\w.\-/:]/g, '_');
  const link = ({run, attempt, sha}: Evidence) =>
    `[${safe(sha.slice(0, 10))} (#${run}.${attempt})](https://github.com/${repository}/actions/runs/${run}/attempts/${attempt})`;
  const history = groups(runs.filter(run => run.main));
  function list(label: string, samples = history) {
    for (const {id, platform, outcomes} of samples.values()) {
      for (const {passed, failed} of flakes(outcomes)) {
        lines.push(`- **${label}**: \`${safe(id)}\` (${safe(platform)}), input \`${safe(passed.inputKey)}\`: passed ${link(passed)}, failed ${link(failed)}.`);
      }
    }
  }
  list('Flaky on main');
  if (retries.length > 1) list('Mixed results on retry in this run', groups(retries));
  for (const {id, platform, inputKey, status} of current) {
    if (status !== 'failed') continue;
    const passed = history.get(`${platform}:${id}`)?.outcomes.get(inputKey)?.passed;
    if (passed) lines.push(`- **Possibly flaky**: \`${safe(id)}\` (${safe(platform)}) failed; same input \`${safe(inputKey)}\` passed ${link(passed)}.`);
  }
  if (lines.length === 2) lines.push('No matching flake evidence.');
  return lines.join('\n');
}

function readSamples(path: string, attempt: number): Sample[] {
  const results: Sample[] = [];
  let invalid = 0;
  for (const line of readFileSync(path, 'utf8').split('\n')) {
    if (!line) continue;
    let row;
    try {
      row = JSON.parse(line);
    } catch (error) {
      if (!(error instanceof SyntaxError)) throw error;
    }
    if (!row || row.attempt !== attempt || !['passed', 'failed', 'skipped'].includes(row.status) ||
        !Number.isFinite(row.durationMs) || row.durationMs < 0 ||
        ![row.id, row.platform, row.inputKey, row.sha].every(s => typeof s === 'string' && s) ||
        !Array.isArray(row.metrics) || !row.metrics.every(validMetric)) {
      invalid++;
      continue;
    }
    results.push(row);
  }
  if (invalid) console.warn(`Ignoring ${invalid} invalid verification results in ${path}`);
  return results;
}

type Command = [string, ...string[]];

function load(root: string, limit: number, branch: string, current?: Run, [gh, ...prefix]: Command = ['gh']) {
  const main = branch === 'main';
  if (!Number.isInteger(limit) || limit < 1 || limit > 100) throw new Error('--limit must be an integer from 1 to 100');
  const options = {cwd: root, encoding: 'utf8' as const, timeout: 15_000, maxBuffer: 16 * 1024 * 1024};
  const api = (path: string) => JSON.parse(execFileSync(gh, [...prefix, 'api', path], options));
  const repository: string = process.env.GITHUB_REPOSITORY ?? api('repos/{owner}/{repo}').full_name;
  const cache = join(process.env.XDG_CACHE_HOME || join(homedir(), '.cache'), 'omgui-dev', 'history-main', repository);
  mkdirSync(cache, {recursive: true});
  const runs: Run[] = [];
  const retries: Run[] = [];
  function attempts(id: number, latest: number, retry = false) {
    for (let attempt = latest; attempt > 0; attempt--) {
      const path = join(cache, `${id}-${attempt}.jsonl`);
      try {
        if (retry || !existsSync(path)) {
          const dir = mkdtempSync(join(cache, '.download-'));
          try {
            const result = spawnSync(gh, [...prefix, 'run', 'download', String(id), '-R', repository,
              '-n', `verification-history-${attempt}`, '-D', dir], options);
            if (result.error) throw result.error;
            if (result.status !== 0) {
              if (/no artifact matches|no valid artifacts found/i.test(result.stderr)) continue;
              throw new Error(result.stderr.trim() || `Failed to download run ${id}`);
            }
            const file = join(dir, 'results.jsonl');
            if (retry) {
              retries.push({id, attempt, main: false, results: readSamples(file, attempt)});
              continue;
            }
            renameSync(file, path);
          } finally {
            rmSync(dir, {recursive: true, force: true});
          }
        }
        runs.push({id, attempt, main, results: readSamples(path, attempt)});
      } catch (error) {
        console.warn(`Ignoring unavailable verification history for ${id}.${attempt}:`, error);
      }
    }
  }
  const workflow = main ? 'release.yml' : 'ci.yml';
  const query = new URLSearchParams({branch, status: 'completed', per_page: String(limit)});
  if (main) query.set('event', 'push');
  const source = `repos/${repository}/actions/workflows/${workflow}/runs?${query}`;
  const {workflow_runs} = api(source);
  if (current) {
    (current.main ? runs : retries).push(current);
    attempts(current.id, current.attempt - 1, !current.main);
  }
  for (const {id, run_attempt, event, head_branch} of workflow_runs) {
    if ((main && event !== 'push') || head_branch !== branch || id === current?.id) continue;
    attempts(id, run_attempt);
  }
  return {repository, runs, retries, main};
}

export function history(root: string, args: string[], gh?: Command) {
  const {values} = parseArgs({args, options: {
    branch: {type: 'string', default: 'main'},
    check: {type: 'string'}, limit: {type: 'string', default: '10'}, 'suggest-budgets': {type: 'boolean'}, json: {type: 'boolean'},
  }});
  const {repository, runs, main} = load(root, Number(values.limit), values.branch, undefined, gh);
  return {repository, runs: runs.map(({id, attempt, main, results}) => ({id, attempt, main, samples: results.length})),
    checks: summarize(runs, values.check, values['suggest-budgets'], main)};
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const id = Number(process.env.GITHUB_RUN_ID);
  const attempt = Number(process.env.GITHUB_RUN_ATTEMPT);
  const main = process.env.GITHUB_REF === 'refs/heads/main' && process.env.GITHUB_EVENT_NAME === 'push';
  const results = readSamples(process.argv[2], attempt);
  const {repository, runs, retries} = load(process.cwd(), 10, 'main', {id, attempt, main, results});
  console.log(summary(runs, main ? [] : results, repository, retries));
}
