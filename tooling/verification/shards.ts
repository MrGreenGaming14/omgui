#!/usr/bin/env -S npx --no-install tsx --tsconfig ../tooling/tsconfig.json
import {execFile, spawn} from 'node:child_process';
import {randomBytes} from 'node:crypto';
import {once} from 'node:events';
import {mkdtemp, rm, writeFile} from 'node:fs/promises';
import {availableParallelism, tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {createInterface} from 'node:readline';
import type {Readable} from 'node:stream';
import {fileURLToPath} from 'node:url';
import {promisify} from 'node:util';
import {discover, select} from './catalog.ts';
import type {Catalog, Check} from './catalog.ts';
import type {ObservationAudit} from './observe.ts';
import {optimize} from './optimize.ts';
import {platforms} from './platforms.ts';
import {saveTimings, timings} from './result-state.ts';
import type {Timing} from './result-state.ts';
import type {Result} from './run.ts';

const root = fileURLToPath(new URL('../../', import.meta.url));
const cli = fileURLToPath(new URL('../cli/index.ts', import.meta.url));
const exec = promisify(execFile);
const workerStartupMs = 2_500;
const cpusPerElectron = 2;

type Shard = {checks: Check[]; estimatedMs: number; batches: number};
type Report = {results: Result[]; observations?: ObservationAudit};
type Worker = Report & {elapsedMs: number; error?: string};

export function selectRuntimeChecks(catalog: Catalog, input: string | undefined, platform: string): Check[] {
  if (!input?.trim()) throw new Error('RUNTIME_FILES must list at least one desktop scenario');
  const files = new Set<string>();
  for (const file of input.trim().split(/\s+/)) {
    if (files.has(file)) throw new Error(`Duplicate RUNTIME_FILES entry: ${file}`);
    files.add(file);
  }
  const checks = select(catalog, {tiers: ['runtime', 'lifecycle'], platform}).filter(check => files.delete(check.file));
  if (files.size) throw new Error(`No matching desktop scenarios on ${platform}: ${[...files].join(', ')}`);
  return checks;
}

export function planShards(checks: Check[], history: Record<string, Timing>, observe: ReadonlySet<string>, platform: string,
    parallelism: number) {
  let plan = optimize(checks, history, observe);
  if (!Number.isSafeInteger(plan.estimatedWorkMs) || plan.batchEstimates.some(({durationMs}) => durationMs < 0)) {
    plan = optimize(checks, {}, observe);
  }
  const {batchEstimates, batches, estimatedWorkMs, unknownChecks} = plan;
  const ranked = batchEstimates.map(({durationMs}, index) => ({index, durationMs}))
    .sort((a, b) => b.durationMs - a.durationMs || a.index - b.index);
  const limit = platform === 'linux' ? Math.min(batches.length, 4, Math.floor(parallelism / cpusPerElectron)) : 1;
  function assign(count: number) {
    const lanes = Array.from({length: count}, () => ({indices: [] as number[], totalMs: 0}));
    for (const {index, durationMs} of ranked) {
      let lane = lanes[0];
      for (const candidate of lanes) {
        if (candidate.totalMs < lane.totalMs ||
            (candidate.totalMs === lane.totalMs && candidate.indices.length < lane.indices.length)) lane = candidate;
      }
      lane.indices.push(index);
      lane.totalMs += durationMs;
    }
    return {lanes, longestMs: Math.max(...lanes.map(lane => lane.totalMs))};
  }
  let layout = assign(1);
  for (let count = 2; count <= limit; count++) {
    const candidate = assign(count);
    if (layout.longestMs - candidate.longestMs >= workerStartupMs) layout = candidate;
  }
  const shards = layout.lanes.map(({indices, totalMs}): Shard => ({
    checks: indices.flatMap(index => batches[index]), estimatedMs: totalMs, batches: indices.length,
  }));
  const hits = batchEstimates.filter(estimate => estimate.source === 'measured').length;
  return {shards, hits, misses: batches.length - hits, unknownChecks, estimatedWorkMs, estimatedWallMs: layout.longestMs};
}

export function readShardReport(stdout: string, checks: Check[], observing: boolean): Report {
  const report: Partial<Report> | null = JSON.parse(stdout);
  if (!report || !Array.isArray(report.results)) throw new Error('Verification worker did not return results');
  const expected = new Map(checks.map(check => [check.id, check]));
  for (const result of report.results) {
    const check = result && expected.get(result.id);
    if (!check || result.file !== check.file || result.tier !== check.tier || result.platform !== process.platform ||
        !['passed', 'failed', 'skipped'].includes(result.status) || (result.status === 'passed' && !result.executed)) {
      throw new Error(`Unexpected or duplicate verification result: ${result?.id}`);
    }
    expected.delete(result.id);
  }
  if (expected.size) throw new Error(`Missing verification results: ${[...expected.keys()].join(', ')}`);
  if (observing && !report.observations) throw new Error('Verification worker did not return its observation audit');
  return {results: report.results, observations: report.observations};
}

async function onDisplay<T>(directory: string, env: NodeJS.ProcessEnv, work: () => Promise<T>): Promise<T> {
  if (process.platform !== 'linux') return work();
  const authority = join(directory, 'xauth');
  const cookie = randomBytes(16).toString('hex');
  await writeFile(authority, '', {mode: 0o600});
  const authorize = (display: string) => exec('xauth', ['-f', authority, 'add', display, 'MIT-MAGIC-COOKIE-1', cookie], {timeout: 10_000});
  await authorize(':0');
  const server = spawn('Xvfb', ['-displayfd', '3', '-screen', '0', '1280x1024x24', '-nolisten', 'tcp', '-auth', authority], {
    stdio: ['ignore', 'ignore', 'inherit', 'pipe'],
  });
  const closed = once(server, 'close').then(([code, signal]) => signal ?? `exit ${code}`, (error: Error) => error.message);
  const lines = createInterface({input: server.stdio[3] as Readable});
  try {
    const [display] = await Promise.race([
      once(lines, 'line', {signal: AbortSignal.timeout(10_000)}).catch(cause => {
        throw new Error('Xvfb did not report a display within 10 seconds', {cause});
      }),
      closed.then(reason => { throw new Error(`Xvfb stopped before reporting its display (${reason})`); }),
    ]);
    if (!/^\d+$/.test(display)) throw new Error(`Xvfb reported an invalid display: ${JSON.stringify(display)}`);
    env.DISPLAY = `:${display}`;
    if (display !== '0') await authorize(env.DISPLAY);
    env.XAUTHORITY = authority;
    return await work();
  } finally {
    lines.close();
    server.kill();
    const timeout = setTimeout(() => server.kill('SIGKILL'), 2_000).unref();
    try {
      await closed;
    } finally {
      clearTimeout(timeout);
    }
  }
}

async function runShard(shard: Shard, observe: ReadonlySet<string>): Promise<Worker> {
  const start = performance.now();
  let directory: string | undefined;
  let report: Report & {error?: string};
  try {
    directory = await mkdtemp(join(tmpdir(), 'omgui-ci-'));
    const env: NodeJS.ProcessEnv = {...process.env, TMPDIR: directory, TMP: directory, TEMP: directory};
    delete env.OMGUI_TIMINGS;
    report = await onDisplay(directory, env, async () => {
      const child = spawn(process.execPath, [...process.execArgv, cli, 'verify', '--files', ...shard.checks.map(check => check.file)], {
        cwd: join(root, 'desktop'), env, stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true,
      });
      let stdout = '';
      child.stdout.setEncoding('utf8').on('data', (text: string) => { stdout += text; });
      const [code, signal] = await once(child, 'close');
      const termination = signal ?? `exit ${code}`;
      let report: Report;
      try {
        report = readShardReport(stdout, shard.checks, shard.checks.some(check => observe.has(check.id)));
      } catch (error) {
        throw new Error(`Invalid verification report (${termination}): ${(error as Error).message}`, {cause: error});
      }
      const reportedFailure = report.results.some(result => result.status !== 'passed') || report.observations?.violations.length;
      const error = code === 0 || (code === 1 && reportedFailure) ? undefined : `Worker terminated with ${termination}`;
      return {...report, error};
    });
  } catch (error) {
    report = {results: [], error: (error as Error).message};
  }
  if (directory) {
    try {
      await rm(directory, {recursive: true, force: true, maxRetries: 3});
    } catch (error) {
      const message = `Cannot clean worker state: ${(error as Error).message}`;
      report.error = report.error ? `${report.error}; ${message}` : message;
    }
  }
  return {...report, elapsedMs: Math.round(performance.now() - start)};
}

function observationIds(checks: Check[]) {
  const input: unknown = JSON.parse(process.env.OMGUI_OBSERVE_FILES ?? '[]');
  if (!Array.isArray(input) || !input.every(file => typeof file === 'string')) {
    throw new Error('OMGUI_OBSERVE_FILES must be a JSON array of check paths');
  }
  const files = new Set(input);
  return new Set(checks.filter(check => files.has(check.file)).map(check => check.id));
}

async function main() {
  if (!platforms.some(({node}) => node === process.platform)) throw new Error(`Unsupported desktop CI platform: ${process.platform}`);
  const checks = selectRuntimeChecks(discover(root), process.env.RUNTIME_FILES, process.platform);
  const observe = observationIds(checks);
  const history = timings(root);
  const cpus = availableParallelism();
  const plan = planShards(checks, history, observe, process.platform, cpus);
  const {shards, hits, misses, unknownChecks, estimatedWallMs, estimatedWorkMs} = plan;
  const balance = estimatedWallMs ? Math.round(estimatedWorkMs / estimatedWallMs / shards.length * 100) : 100;
  console.error(`Electron shards: ${checks.length} checks, ${shards.length} workers on ${cpus} CPUs, ${hits} timing hits, ${misses} timing misses ` +
    `(${unknownChecks} unmeasured checks); estimated ${estimatedWorkMs} ms work / ${estimatedWallMs} ms wall, ${balance}% balance`);
  const reports = await Promise.all(shards.map(shard => runShard(shard, observe)));
  const shardErrors = reports.flatMap(({error}, index) => error ? [`Shard ${index + 1}: ${error}`] : []);
  for (const [index, {checks, estimatedMs, batches}] of shards.entries()) {
    console.error(`Shard ${index + 1}: ${checks.length} checks in ${batches} batches, ${estimatedMs} ms planned / ${reports[index].elapsedMs} ms elapsed`);
  }
  const results = reports.flatMap(report => report.results);
  const observed = reports.flatMap(report => report.observations ? [report.observations] : []);
  const traced = new Set(observed.flatMap(audit => audit.observed));
  const observations = observe.size ? {
    platform: process.platform,
    available: traced.size === observe.size && observed.every(audit => audit.available),
    observed: [...traced].sort(),
    unobserved: [...observe].filter(id => !traced.has(id)).sort(),
    violations: observed.flatMap(audit => audit.violations).sort(),
  } : undefined;
  console.log(JSON.stringify({results, observations, shardErrors: shardErrors.length ? shardErrors : undefined}, null, 2));
  if (shardErrors.length || observations?.violations.length || observations?.unobserved.length ||
      results.some(result => result.status !== 'passed')) process.exitCode = 1;
  saveTimings(history, results);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch(error => {
    console.error(JSON.stringify({error: error.message}));
    process.exitCode = 1;
  });
}
