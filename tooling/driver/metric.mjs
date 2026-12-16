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

export function measurements(directory, file) {
  try {
    return readFileSync(metricPath(directory, file), 'utf8').trimEnd().split('\n').map(line => JSON.parse(line));
  } catch (error) {
    if (error.code === 'ENOENT') return [];
    throw error;
  }
}

export function evaluateBudgets(result) {
  if (!result.metrics) return;
  for (const {name, value, unit, budget} of result.metrics) {
    if (!budget) continue;
    const limit = budget.lt ?? budget.lte;
    if (budget.lt !== undefined ? value < limit : value <= limit) continue;
    const message = `${name}: ${value} ${unit}; budget ${budget.lt !== undefined ? '<' : '<='} ${limit} ${unit}`;
    result.status = 'failed';
    result.message = result.message ? `${result.message}; ${message}` : message;
  }
}
