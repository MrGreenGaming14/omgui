import {createHash} from 'node:crypto';
import {appendFileSync, readFileSync} from 'node:fs';
import {join} from 'node:path';

function metricPath(directory, file) {
  return join(directory, `metrics-${createHash('sha256').update(file).digest('hex')}.jsonl`);
}

export function reporter(directory, file) {
  return function metric(name, value, {unit, budget}) {
    if (typeof name !== 'string' || !name || !Number.isFinite(value) || typeof unit !== 'string' || !unit) {
      throw new TypeError('A metric requires a name, finite value and unit');
    }
    if (budget !== undefined) {
      const [op] = Object.keys(budget);
      if (Object.keys(budget).length !== 1 || !['lt', 'lte'].includes(op)) throw new TypeError(`Invalid budget for ${name}`);
      const limits = budget[op];
      const limit = typeof limits === 'number' ? limits : limits[process.platform] ?? limits.default;
      if (!Number.isFinite(limit)) throw new TypeError(`Invalid budget for ${name} on ${process.platform}`);
      budget = {[op]: limit};
    }
    const entry = {name, value, unit, budget};
    if (directory) appendFileSync(metricPath(directory, file), JSON.stringify(entry) + '\n');
    else console.log(JSON.stringify(entry));
  };
}

export const metric = reporter(process.env.OMGUI_METRIC_DIR, process.argv[1]);

export function validMetric(entry) {
  if (!entry || typeof entry.name !== 'string' || !entry.name || typeof entry.unit !== 'string' || !entry.unit ||
      !Number.isFinite(entry.value)) return false;
  const {budget} = entry;
  return budget === undefined || !!budget && typeof budget === 'object' && Object.keys(budget).length === 1 &&
    (Number.isFinite(budget.lt) || Number.isFinite(budget.lte));
}

function fail(result, message) {
  result.status = 'failed';
  result.message = result.message ? `${result.message}; ${message}` : message;
}

export function measurements(directory, file, result) {
  result.metrics = [];
  let text;
  try {
    text = readFileSync(metricPath(directory, file), 'utf8');
  } catch (error) {
    if (error.code !== 'ENOENT') fail(result, error.message);
    return;
  }
  let invalid = false;
  for (const line of text.trimEnd().split('\n')) {
    try {
      const entry = JSON.parse(line);
      if (validMetric(entry)) result.metrics.push(entry);
      else invalid = true;
    } catch (error) {
      if (!(error instanceof SyntaxError)) throw error;
      invalid = true;
    }
  }
  if (invalid) fail(result, 'Invalid or incomplete metric data');
  evaluateBudgets(result);
}

export function evaluateBudgets(result) {
  if (!result.metrics) return;
  for (const {name, value, unit, budget} of result.metrics) {
    if (!budget) continue;
    const limit = budget.lt ?? budget.lte;
    if (budget.lt !== undefined ? value < limit : value <= limit) continue;
    const message = `${name}: ${value} ${unit}; budget ${budget.lt !== undefined ? '<' : '<='} ${limit} ${unit}`;
    fail(result, message);
  }
}
