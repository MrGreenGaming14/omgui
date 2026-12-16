import {appendFileSync, readdirSync, readFileSync} from 'node:fs';
import {join} from 'node:path';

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
    if (directory) appendFileSync(join(directory, `metrics-${process.pid}.jsonl`), JSON.stringify({file, entry}) + '\n');
    else console.log(JSON.stringify(entry));
  };
}

export const metric = reporter(process.env.OMGUI_METRIC_DIR, process.argv[1]);

export function measurements(directory) {
  const byFile = new Map();
  for (const name of readdirSync(directory)) {
    if (!/^metrics-\d+\.jsonl$/.test(name)) continue;
    for (const line of readFileSync(join(directory, name), 'utf8').trimEnd().split('\n')) {
      const {file, entry} = JSON.parse(line);
      if (!byFile.has(file)) byFile.set(file, []);
      byFile.get(file).push(entry);
    }
  }
  return byFile;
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
