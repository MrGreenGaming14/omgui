import {globSync, mkdtempSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {run} from 'node:test';
import type {TestEvent} from 'node:test/reporters';
import {fileURLToPath} from 'node:url';
import {inspect} from 'node:util';
import {measurements} from '../driver/metric.mjs';

type Summary = Extract<TestEvent, {type: 'test:summary'}>['data'];

interface FileResult {
  file: string;
  skippedSuite: boolean;
  summary?: Summary;
  failure?: string;
  output: string;
}

const [tier, verbosity, ...paths] = process.argv.slice(2);
if (tier === 'unit') process.env.TSX_TSCONFIG_PATH = fileURLToPath(new URL('../../desktop/tsconfig.base.json', import.meta.url));
if (tier === 'native') process.env.OMGUI_NODE_KEY_STORE = 'file';
if (tier === 'tooling') {
  process.env.TSX_TSCONFIG_PATH = resolve('../tooling/tsconfig.json');
  if (!paths.length) {
    for (const path of globSync('tooling/**/*.test.ts', {cwd: '..'})) paths.push(path.replaceAll('\\', '/'));
  }
}
const files = new Map<string, FileResult>();
for (const file of paths) files.set(resolve('..', file), {file, skippedSuite: false, output: ''});

function log(file: FileResult, text: string) {
  file.output = (file.output + text).slice(-16_384);
}

const directory = mkdtempSync(join(tmpdir(), 'omgui-metrics-'));
process.env.OMGUI_METRIC_DIR = directory;
process.on('exit', () => rmSync(directory, {recursive: true, force: true}));
const stream = run({
  concurrency: true,
  files: [...files.keys()],
  execArgv: tier === 'native' ? [] : ['--import', 'tsx'],
});
for await (const event of stream as AsyncIterable<TestEvent>) {
  if (!event.data || !('file' in event.data) || !event.data.file) continue;
  const file = files.get(event.data.file);
  switch (event.type) {
    case 'test:summary':
      if (file) {
        const {success, counts} = event.data;
        if (success && counts.passed && counts.passed === counts.tests && !file.failure && !file.skippedSuite && verbosity !== 'verbose') {
          publish(event.data.file, file, event.data);
          files.delete(event.data.file);
        } else {
          file.summary = event.data;
        }
      }
      break;
    case 'test:stdout':
    case 'test:stderr':
      if (file) log(file, event.data.message);
      break;
    case 'test:pass':
    case 'test:fail': {
      if (event.data.skip !== undefined || event.data.todo !== undefined) {
        if (file && event.data.details.type === 'suite') file.skippedSuite = true;
        break;
      }
      if (event.type === 'test:pass') break;
      const {name, details: {error}} = event.data;
      const cause = error.cause ?? error;
      const diagnostic = `${name}\n${inspect(cause, {depth: 3, colors: false})}\n`;
      if (file) {
        file.failure ??= `${name}: ${cause instanceof Error ? cause.message : String(cause)}`;
        log(file, diagnostic);
      } else {
        process.stderr.write(diagnostic);
      }
      break;
    }
  }
}

for (const [path, file] of files) publish(path, file, file.summary);

function publish(path: string, {file, skippedSuite, failure, output}: FileResult, summary?: Summary) {
  const counts = summary?.counts;
  let status: 'failed' | 'passed';
  let message: string | undefined;
  if (failure || summary?.success === false) {
    status = 'failed';
    message = failure ?? 'Node reported a test failure';
  } else if (counts?.skipped || counts?.todo || skippedSuite) {
    status = 'failed';
    message = 'Test cases or suites were skipped or marked todo';
  } else if (counts?.passed && counts.passed === counts.tests) {
    status = 'passed';
  } else {
    status = 'failed';
    message = 'No test cases ran';
  }
  const result = {status, message};
  measurements(directory, path, result);
  if (result.status === 'failed') process.exitCode = 1;
  process.stdout.write(JSON.stringify({
    check: file,
    ...result,
    durationMs: summary?.duration_ms,
    tests: counts && {
      total: counts.tests,
      passed: counts.passed,
      failed: counts.tests - counts.passed - counts.skipped - counts.todo - counts.cancelled,
      skipped: counts.skipped,
      todo: counts.todo,
      cancelled: counts.cancelled,
    },
    output: output && (result.status === 'failed' || verbosity === 'verbose') ? output.trimEnd() : undefined,
  }) + '\n');
}
