import {spawn} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {once} from 'node:events';
import {existsSync, mkdirSync, mkdtempSync, renameSync, writeFileSync} from 'node:fs';
import {join, resolve} from 'node:path';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';
import {evaluateBudgets, validMetric} from '../driver/metric.mjs';
import type {Metric} from '../driver/metric.mjs';
import type {Check, Tier} from './catalog.ts';
import {createObserver} from './observe.ts';
import {optimize} from './optimize.ts';
import {fingerprint, openHistory, readHistory, saveTimings, timings} from './result-state.ts';

const testRunner = fileURLToPath(new URL('./result-tests.ts', import.meta.url));
const scripts: Partial<Record<string, string>> = {'repo.lint': 'lint', 'repo.typecheck': 'typecheck', 'repo.tooling': 'test:tooling'};

type Status = 'passed' | 'failed' | 'skipped';

interface Outcome {
  metrics?: Metric[];
  status: Status;
  executed: boolean;
  durationMs: number;
  message?: string;
  output?: string;
  tests?: {total: number; passed: number; failed: number; skipped: number; todo: number; cancelled: number};
  artifact?: string;
}

export interface Result extends Outcome {
  metrics: Metric[];
  id: string;
  feature: string;
  tier: Tier;
  file: string;
  finishedAt: string;
  batch?: {id: string; durationMs: number; size: number};
  platform: string;
  stale: boolean;
}

interface Options {
  artifacts?: string;
  verbose?: boolean;
  observe?: ReadonlySet<string>;
}

interface Invocation {
  cwd: string;
  verbose?: boolean;
  shell?: boolean;
  screenshot?: string;
  read?: (line: string, elapsed: number) => boolean;
}

interface ProcessResult {
  durationMs: number;
  started: boolean;
  error?: string;
  output: string;
}

async function invoke(command: string, args: string[], options: Invocation): Promise<ProcessResult> {
  const start = performance.now();
  const env = options.screenshot || process.env.OMGUI_RESULT_DIR || process.env.NODE_TEST_CONTEXT !== undefined ? {...process.env} : undefined;
  if (env) {
    delete env.NODE_TEST_CONTEXT;
    delete env.OMGUI_RESULT_DIR;
    if (options.screenshot) env.OMGUI_SCREENSHOT = options.screenshot;
  }
  const child = spawn(command, args, {
    cwd: options.cwd, shell: options.shell, env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true,
  });
  let output = '';
  let started = false;
  child.once('spawn', () => { started = true; });
  function log(text: string) {
    if (options.verbose) process.stderr.write(text);
    output = (output + text).slice(-16_384);
  }
  if (options.read) {
    const read = options.read;
    createInterface({input: child.stdout, crlfDelay: Infinity}).on('line', line => {
      if (!read(line, performance.now() - start)) log(line + '\n');
    });
  } else {
    child.stdout.setEncoding('utf8').on('data', log);
  }
  child.stderr.setEncoding('utf8').on('data', log);
  let error: string | undefined;
  try {
    const [code, signal] = await once(child, 'close');
    if (signal) error = `Terminated by ${signal}`;
    else if (code !== 0) error = `Exited with code ${code}`;
  } catch (cause) {
    error = cause instanceof Error ? cause.message : String(cause);
  }
  return {durationMs: Math.round(performance.now() - start), started, error, output: output.trimEnd()};
}

function ciPublisher(directory: string) {
  const {CI_INPUT_KEY: inputKey, GITHUB_SHA: sha, GITHUB_RUN_ATTEMPT} = process.env;
  const attempt = Number(GITHUB_RUN_ATTEMPT);
  if (!inputKey || !sha || !Number.isSafeInteger(attempt) || attempt < 1) throw new Error('Missing CI result metadata');
  const saved = new Map<string, Status>();
  return (id: string, {status, durationMs, metrics = []}: Outcome) => {
    if (saved.get(id) === status) return;
    const path = join(directory, `results-${id}.jsonl`);
    const entry = {id, platform: process.platform, sha, attempt, inputKey, status, durationMs, metrics};
    writeFileSync(`${path}.tmp`, JSON.stringify(entry) + '\n');
    renameSync(`${path}.tmp`, path);
    saved.set(id, status);
  };
}

async function execute(checks: Check[], root: string, verbose?: boolean, screenshot?: string,
    trace?: ReturnType<ReturnType<typeof createObserver>>, publish?: (id: string, outcome: Outcome) => void): Promise<Outcome[]> {
  const [{tier, id}] = checks;
  const desktop = join(root, 'desktop');
  if (tier === 'static') {
    const script = Object.hasOwn(scripts, id) ? scripts[id] : undefined;
    if (!script) return [{status: 'failed', executed: false, durationMs: 0, message: `No npm script registered for ${id}`}];
    const shell = process.platform === 'win32';
    const metrics: Metric[] = [];
    let failure: string | undefined;
    let passed = false;
    function read(line: string) {
      if (!line.startsWith('{"check":')) return false;
      let report;
      try {
        report = JSON.parse(line);
      } catch (error) {
        if (!(error instanceof SyntaxError)) throw error;
      }
      if (!report || typeof report.check !== 'string' || !['passed', 'failed', 'skipped'].includes(report.status) ||
          !Array.isArray(report.metrics) || !report.metrics.every(validMetric)) {
        failure ??= 'Invalid tooling result';
        return false;
      }
      for (const metric of report.metrics) metrics.push(metric);
      passed ||= report.status === 'passed';
      if (report.status !== 'failed') return !verbose;
      failure ??= `${report.check}: ${report.message}`;
      return false;
    }
    const {error, durationMs, output, started} = await invoke(shell ? 'npm.cmd' : 'npm', ['run', script],
      {cwd: desktop, shell, verbose, read: id === 'repo.tooling' ? read : undefined});
    if (id === 'repo.tooling' && !error && !passed) failure ??= 'No tooling tests passed';
    return [{status: error || failure ? 'failed' : 'passed', executed: started, message: failure ?? error, durationMs,
      metrics, output: error || failure ? output || undefined : undefined}];
  }

  const tests = tier === 'unit' || tier === 'native';
  const allowsSkip = tests || checks.length > 1;
  const files = checks.map(check => check.file);
  const expected = new Map(checks.map(check => [check.file, check.id]));
  const reports = new Map<string, Outcome>();
  let lastReportMs = 0;
  const args = tests ? ['--experimental-strip-types', testRunner, tier, verbose ? 'verbose' : 'quiet', ...files]
    : [join(root, 'tooling/driver/run.mjs'), ...files];
  const invocation = trace?.wrap(process.execPath, args);
  const {durationMs, error, output} = await invoke(invocation?.command ?? process.execPath, invocation?.args ?? args, {
    cwd: tests ? desktop : root, verbose, screenshot,
    read(line, elapsed) {
      const json = line.trimStart();
      if (!json.startsWith('{')) return false;
      let report: Partial<Outcome> & {check?: string};
      try {
        report = JSON.parse(json);
      } catch (error) {
        if (error instanceof SyntaxError) return false;
        throw error;
      }
      if (!report.check) return false;
      const id = expected.get(report.check);
      if (!id) return false;
      const {check, status, message, output, tests: testCounts} = report;
      if (status !== 'passed' && status !== 'failed' && !(allowsSkip && status === 'skipped')) return false;
      const durationMs = typeof report.durationMs === 'number' && Number.isFinite(report.durationMs) && report.durationMs >= 0
        ? report.durationMs : elapsed - lastReportMs;
      lastReportMs = elapsed;
      const executed = tests ? !!testCounts && testCounts.passed + testCounts.failed > 0 : status !== 'skipped';
      const previous = reports.get(check);
      if (previous) {
        reports.set(check, {
          status: 'failed', executed: executed || previous.executed,
          message: 'Received more than one result for this check', durationMs: Math.round(durationMs),
        });
      } else {
        if (verbose && output) process.stderr.write(output + '\n');
        const outcome = {status, executed, message, output, metrics: report.metrics, tests: testCounts, durationMs: Math.round(durationMs)};
        if (report.metrics !== undefined && (!Array.isArray(report.metrics) || !report.metrics.every(validMetric))) {
          outcome.status = 'failed';
          outcome.message = 'Invalid check metrics';
          outcome.metrics = [];
        } else if (status !== 'failed') evaluateBudgets(outcome);
        reports.set(check, outcome);
        publish?.(id, outcome);
      }
      return true;
    },
  });
  const unexplainedExit = error && reports.size === expected.size && [...reports.values()].every(r => r.status !== 'failed');
  const artifact = screenshot && existsSync(screenshot) ? screenshot : undefined;
  return files.map(file => {
    const report = reports.get(file);
    if (!report) return {
      status: 'failed', executed: false, durationMs: Math.max(0, Math.round(durationMs - lastReportMs)), artifact,
      message: `No ${tests ? 'test runner' : 'driver'} result for ${file}${error ? ` (${error})` : ''}`,
      output: output || undefined,
    };
    if (unexplainedExit) return {...report, status: 'failed', message: `${error} after reporting results without failures`, output: output || report.output, artifact};
    if (report.status === 'failed') return {...report, output: [report.output, output].filter(Boolean).join('\n') || undefined, artifact};
    return {...report, artifact};
  });
}

export async function run(root: string, checks: Check[], options: Options = {}): Promise<Result[]> {
  if (!checks.length) return [];
  root = resolve(root);
  const costs = timings(root);
  const plan = optimize(checks, costs, options.observe);
  const observer = options.observe?.size ? createObserver(root) : undefined;
  const publish = process.env.OMGUI_RESULT_DIR ? ciPublisher(process.env.OMGUI_RESULT_DIR) : undefined;
  const history = openHistory(root);
  const executed: Result[] = [];
  const inputs = new Map<string, string | null>();
  let artifacts: string | undefined;
  let artifactNumber = 0;
  function record(check: Check, outcome: Outcome, batch?: Result['batch']) {
    const {id, feature, tier, file} = check;
    const result: Result = {
      id, feature, tier, file, ...outcome, metrics: outcome.metrics ?? [], batch,
      platform: process.platform, finishedAt: new Date().toISOString(), stale: false,
    };
    publish?.(id, result);
    history.save(result, inputs.get(file) ?? null);
    executed.push(result);
  }
  async function launch(index: number) {
    const batch = plan.batches[index].filter(check => {
      if (!inputs.has(check.file)) inputs.set(check.file, fingerprint(join(root, check.file)));
      if (check.platforms && !check.platforms.includes(process.platform)) {
        record(check, {status: 'skipped', executed: false, durationMs: 0, message: `Not supported on ${process.platform}`});
        return false;
      }
      if (inputs.get(check.file) !== null) return true;
      record(check, {status: 'failed', executed: false, durationMs: 0, message: `Missing check file: ${check.file}`});
      return false;
    });
    if (!batch.length) return;
    const {tier, id, group} = batch[0];
    let screenshot: string | undefined;
    if (options.artifacts && (tier === 'runtime' || tier === 'lifecycle')) {
      if (!artifacts) {
        const directory = resolve(root, options.artifacts);
        mkdirSync(directory, {recursive: true});
        artifacts = mkdtempSync(join(directory, 'omgui-'));
      }
      const name = (group ?? id).replace(/[^a-zA-Z0-9_.-]/g, '-').slice(0, 80);
      screenshot = join(artifacts, `${++artifactNumber}-${name}.png`);
    }
    const trace = options.observe?.has(id) ? observer?.(batch) : undefined;
    const start = performance.now();
    let outcomes: Outcome[] | undefined;
    try {
      outcomes = await execute(batch, root, options.verbose, screenshot, trace, publish);
    } finally {
      if (trace) {
        const passed = outcomes?.[0].status === 'passed';
        if (!trace.finish(passed ? [id] : []) && passed) throw new Error(`${id}: no file access evidence collected`);
      }
    }
    const measurement = {id: randomUUID(), durationMs: Math.round(performance.now() - start), size: batch.length};
    for (const [i, check] of batch.entries()) record(check, outcomes[i], measurement);
  }
  try {
    for (const stage of plan.stages) {
      const lanes = await Promise.allSettled(stage.map(async lane => {
        for (const index of lane) await launch(index);
      }));
      for (const lane of lanes) if (lane.status === 'rejected') throw lane.reason;
    }
  } finally {
    history.close();
  }
  saveTimings(costs, executed);
  return executed;
}

export function results(root: string): Record<string, Result> {
  return readHistory(root);
}

function counts() {
  return {registered: 0, executed: 0, passed: 0, failed: 0, skipped: 0, unrun: 0, stale: 0};
}

export function coverage(checks: Check[], history: Record<string, Result>) {
  const summary = counts();
  const byTier = {static: counts(), unit: counts(), native: counts(), runtime: counts(), lifecycle: counts()};
  const registrations = checks.map(check => {
    const result = history[check.id];
    const status = !result ? 'unrun' : result.stale || result.file !== check.file || result.tier !== check.tier ? 'stale' : result.status;
    const tier = byTier[check.tier];
    summary.registered++;
    tier.registered++;
    summary[status]++;
    tier[status]++;
    if (status !== 'stale' && result?.executed) {
      summary.executed++;
      tier.executed++;
    }
    return {...check, status, result};
  });
  return {...summary, byTier, checks: registrations};
}
