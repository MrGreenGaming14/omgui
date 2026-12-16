import {execFileSync, spawnSync} from 'node:child_process';
import {existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync} from 'node:fs';
import {homedir} from 'node:os';
import {join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {parseArgs} from 'node:util';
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
      if (!pair[status] || pair.passed?.run === pair.failed?.run) {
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
    !!pair.passed && !!pair.failed && pair.passed.run !== pair.failed.run);
}

export function summarize(runs: Run[], check?: string, suggest = false) {
  return [...groups(runs, check).values()].map(({id, platform, passed, failed, durations, outcomes, metrics}) => {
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

export function summary(runs: Run[], current: Sample[], repository: string) {
  const lines = ['### Verification history', ''];
  const safe = (s: string) => s.replace(/[^\w.\-/:]/g, '_');
  const link = ({run, attempt, sha}: Evidence) =>
    `[${safe(sha.slice(0, 10))} (#${run}.${attempt})](https://github.com/${repository}/actions/runs/${run}/attempts/${attempt})`;
  for (const {id, platform, outcomes} of groups(runs.filter(run => run.main)).values()) {
    for (const {passed, failed} of flakes(outcomes)) {
      lines.push(`- **Flaky on main**: \`${safe(id)}\` (${safe(platform)}), input \`${safe(passed.inputKey)}\`: passed ${link(passed)}, failed ${link(failed)}.`);
    }
  }
  const history = groups(runs);
  for (const {id, platform, inputKey, status} of current) {
    if (status !== 'failed') continue;
    const passed = history.get(`${platform}:${id}`)?.outcomes.get(inputKey)?.passed;
    if (passed) lines.push(`- **Possibly flaky**: \`${safe(id)}\` (${safe(platform)}) failed; same input \`${safe(inputKey)}\` passed ${link(passed)}.`);
  }
  if (lines.length === 2) lines.push('No matching flake evidence.');
  return lines.join('\n');
}

function readSamples(path: string, attempt: number): Sample[] {
  const text = readFileSync(path, 'utf8').trim();
  if (!text) return [];
  return text.split('\n').map(line => {
    const row = JSON.parse(line);
    if (!row || !['passed', 'failed', 'skipped'].includes(row.status) || !Number.isFinite(row.durationMs) ||
        ![row.id, row.platform, row.inputKey, row.sha].every(s => typeof s === 'string') || !Array.isArray(row.metrics) ||
        !row.metrics.every((m: Metric) => typeof m.name === 'string' && typeof m.unit === 'string' && Number.isFinite(m.value))) {
      throw new Error(`Invalid verification result in ${path}`);
    }
    return row;
  }).filter(row => row.attempt === attempt);
}

function load(root: string, limit: number, prune = false) {
  if (!Number.isInteger(limit) || limit < 1 || limit > 100) throw new Error('--limit must be an integer from 1 to 100');
  const options = {cwd: root, encoding: 'utf8' as const, timeout: 15_000, maxBuffer: 16 * 1024 * 1024};
  const api = (path: string) => JSON.parse(execFileSync('gh', ['api', path], options));
  const repository: string = process.env.GITHUB_REPOSITORY ?? api('repos/{owner}/{repo}').full_name;
  const cache = join(process.env.XDG_CACHE_HOME || join(homedir(), '.cache'), 'omgui-dev', 'history', repository);
  mkdirSync(cache, {recursive: true});
  const runs: Run[] = [];
  for (const main of [true, false]) {
    const source = main ? 'release.yml/runs?branch=main&event=push' : 'ci.yml/runs?event=pull_request';
    const {workflow_runs} = api(`repos/${repository}/actions/workflows/${source}&status=completed&per_page=${limit}`);
    for (const {id, run_attempt} of workflow_runs) {
      if (String(id) === process.env.GITHUB_RUN_ID) continue;
      const path = join(cache, `${id}-${run_attempt}.jsonl`);
      if (!existsSync(path)) {
        const dir = mkdtempSync(join(cache, '.download-'));
        try {
          const result = spawnSync('gh', ['run', 'download', String(id), '-R', repository,
            '-n', `verification-history-${run_attempt}`, '-D', dir], options);
          if (result.error) throw result.error;
          const file = join(dir, 'results.jsonl');
          if (result.status !== 0) {
            if (!/no artifact matches|no valid artifacts found/i.test(result.stderr)) throw new Error(result.stderr.trim() || `Failed to download run ${id}`);
            writeFileSync(file, '');
          }
          renameSync(file, path);
        } finally {
          rmSync(dir, {recursive: true, force: true});
        }
      }
      runs.push({id, attempt: run_attempt, main, results: readSamples(path, run_attempt)});
    }
  }
  if (prune) {
    const keep = new Set(runs.map(({id, attempt}) => `${id}-${attempt}.jsonl`));
    for (const name of readdirSync(cache)) {
      if (/^\d+-\d+\.jsonl$/.test(name) && !keep.has(name)) rmSync(join(cache, name));
    }
  }
  return {repository, runs};
}

export function history(root: string, args: string[]) {
  const {values} = parseArgs({args, options: {
    check: {type: 'string'}, limit: {type: 'string', default: '10'}, 'suggest-budgets': {type: 'boolean'}, json: {type: 'boolean'},
  }});
  const {repository, runs} = load(root, Number(values.limit));
  return {repository, runs: runs.map(({id, attempt, main, results}) => ({id, attempt, main, samples: results.length})),
    checks: summarize(runs, values.check, values['suggest-budgets'])};
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const {repository, runs} = load(process.cwd(), 10, true);
  console.log(summary(runs, readSamples(process.argv[2], Number(process.env.GITHUB_RUN_ATTEMPT)), repository));
}
