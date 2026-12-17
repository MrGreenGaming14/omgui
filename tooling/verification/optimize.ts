import assert from 'node:assert/strict';
import {availableParallelism} from 'node:os';
import type {Check, Tier} from './catalog.ts';
import type {Timing} from './result-state.ts';

export const tiers: Tier[] = ['static', 'unit', 'native', 'runtime', 'lifecycle'];

type Cost = {workMs: number; launchMs: number};
type Observation = {durationMs: number; size?: number; reports: number};
type Estimate = {durationMs: number; source: 'measured' | 'modeled'; unknownChecks: number};
type Planned = {checks: Check[]; estimate: Estimate; active: number};

const defaults: Record<Tier, Cost> = {
  static: {workMs: 1500, launchMs: 0},
  unit: {workMs: 350, launchMs: 100},
  native: {workMs: 120, launchMs: 80},
  runtime: {workMs: 1000, launchMs: 1200},
  lifecycle: {workMs: 3000, launchMs: 1800},
};

function nodeTests(tier: Tier) {
  return tier === 'unit' || tier === 'native';
}

function validDuration(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0;
}

function observedCost(result: Timing, batch?: Observation, legacyRuntime = false): Cost | undefined {
  const {tier, durationMs} = result;
  const reported = (result.executed || result.tests) && validDuration(durationMs);
  if (nodeTests(tier)) return reported ? {workMs: durationMs, launchMs: defaults[tier].launchMs} : undefined;
  const elapsed = batch?.durationMs ?? (reported && (tier === 'static' || legacyRuntime) ? durationMs : undefined);
  if (elapsed === undefined) return;
  const launchMs = Math.min(defaults[tier].launchMs, elapsed / 2);
  return {workMs: (elapsed - launchMs) / (batch?.size ?? batch?.reports ?? 1), launchMs};
}

function leastLoaded(loads: number[]) {
  let best = 0;
  for (let i = 1; i < loads.length; i++) if (loads[i] < loads[best]) best = i;
  return best;
}

function heavier(a: Planned, b: Planned) {
  const left = a.checks[0].id;
  const right = b.checks[0].id;
  return b.estimate.durationMs - a.estimate.durationMs || (left < right ? -1 : left > right ? 1 : 0);
}

function assertCoverage(checks: Check[], batches: Check[][], stages: number[][][]) {
  const remaining = new Map<Check, number>();
  for (const check of checks) remaining.set(check, (remaining.get(check) ?? 0) + 1);
  const scheduled = new Uint8Array(batches.length);
  let pending = batches.length;
  for (const stage of stages) {
    for (const lane of stage) {
      for (const index of lane) {
        const batch = batches[index];
        assert(batch?.length && !scheduled[index], 'Each verification batch must be scheduled exactly once');
        scheduled[index] = 1;
        pending--;
        for (const check of batch) {
          const count = remaining.get(check);
          if (!count) throw new Error(`Unexpected or duplicate scheduled check: ${check.id}`);
          if (count === 1) remaining.delete(check);
          else remaining.set(check, count - 1);
        }
      }
    }
  }
  assert(!pending && !remaining.size, 'Verification plan did not schedule every batch and check');
}

export function optimize(checks: Check[], history: Record<string, Timing>, observe?: ReadonlySet<string>) {
  const parallelism = availableParallelism();
  const reports = checks.length ? Object.values(history) : [];
  const observations = new Map<string, Observation>();
  for (const {platform, batch} of reports) {
    if (platform !== process.platform || !batch || !validDuration(batch.durationMs)) continue;
    const observation = observations.get(batch.id);
    if (observation) observation.reports++;
    else observations.set(batch.id, {durationMs: batch.durationMs, size: batch.size, reports: 1});
  }

  const samples = new Map<Tier, Cost[]>();
  const observed = new Map<Timing, {cost?: Cost; batch?: Observation}>();
  for (const result of reports) {
    if (result.platform !== process.platform) continue;
    const batch = result.batch && observations.get(result.batch.id);
    const cost = observedCost(result, batch);
    if (batch || cost) observed.set(result, {cost, batch});
    if (!cost || cost.workMs + cost.launchMs === 0) continue;
    const tierSamples = samples.get(result.tier);
    if (tierSamples) tierSamples.push(cost);
    else samples.set(result.tier, [cost]);
  }
  const fallbacks = new Map<Tier, Cost>();
  function fallback(tier: Tier) {
    const estimated = fallbacks.get(tier);
    if (estimated) return estimated;
    const list = samples.get(tier);
    const cost = list ? list.sort((a, b) => a.workMs - b.workMs || a.launchMs - b.launchMs)[Math.floor(list.length / 2)]
      : defaults[tier];
    fallbacks.set(tier, cost);
    return cost;
  }

  const byTier = new Map<Tier, Check[]>();
  const timings = new Map<Check, {cost: Cost; known: boolean; batch?: Observation}>();
  for (const check of checks) {
    const tierChecks = byTier.get(check.tier);
    if (tierChecks) tierChecks.push(check);
    else byTier.set(check.tier, [check]);
    if (check.platforms && !check.platforms.includes(process.platform)) continue;
    const result = history[check.id];
    const compatible = result && result.platform === process.platform && result.tier === check.tier && result.file === check.file;
    const prior = compatible ? observed.get(result) : undefined;
    const cost = prior?.cost ?? (compatible && !check.group && !nodeTests(check.tier) && check.tier !== 'static'
      ? observedCost(result, undefined, true) : undefined);
    timings.set(check, {cost: cost ?? fallback(check.tier), known: cost !== undefined, batch: prior?.batch});
  }

  function plan(checks: Check[]): Planned {
    let active = 0;
    let unknownChecks = 0;
    let launchMs = 0;
    let batch: Observation | undefined;
    for (const check of checks) {
      const time = timings.get(check);
      if (!time) continue;
      if (!active) batch = time.batch;
      else if (batch !== time.batch) batch = undefined;
      active++;
      if (!time.known) unknownChecks++;
      launchMs = Math.max(launchMs, time.cost.launchMs);
    }
    if (batch && (batch.size ?? batch.reports) === active) {
      return {checks, active, estimate: {durationMs: batch.durationMs, source: 'measured', unknownChecks: 0}};
    }
    const tier = checks[0].tier;
    const workers = nodeTests(tier) ? Math.min(active, Math.max(1, parallelism - 1)) : 1;
    let workMs = 0;
    if (workers > 1 && workers === active) {
      for (const check of checks) workMs = Math.max(workMs, timings.get(check)?.cost.workMs ?? 0);
    } else if (workers > 1) {
      const loads = Array<number>(workers).fill(0);
      for (const check of checks) {
        const time = timings.get(check);
        if (time) loads[leastLoaded(loads)] += time.cost.workMs;
      }
      for (const load of loads) workMs = Math.max(workMs, load);
    } else {
      for (const check of checks) workMs += timings.get(check)?.cost.workMs ?? 0;
    }
    const source = tier === 'static' && active && !unknownChecks ? 'measured' : 'modeled';
    return {checks, active, estimate: {durationMs: Math.round(launchMs + workMs), source, unknownChecks}};
  }

  const batches: Check[][] = [];
  const stages: number[][][] = [];
  const batchEstimates: Estimate[] = [];
  let estimatedWorkMs = 0;
  let estimatedCriticalPathMs = 0;
  let unknownChecks = 0;
  let unbatched = 0;
  let launches = 0;
  for (const tier of tiers) {
    const tierChecks = byTier.get(tier);
    if (!tierChecks) continue;
    const consolidate = nodeTests(tier);
    if (consolidate) {
      tierChecks.sort((a, b) => (timings.get(b)?.cost.workMs ?? 0) - (timings.get(a)?.cost.workMs ?? 0) ||
        (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
    }
    const loose: Planned[] = [];
    const groups = new Map<string, Check[]>();
    for (const check of tierChecks) {
      const key = tier === 'static' || observe?.has(check.id) ? undefined : consolidate ? tier : check.group;
      if (key === undefined) loose.push(plan([check]));
      else {
        const group = groups.get(key);
        if (group) group.push(check);
        else groups.set(key, [check]);
      }
    }
    loose.sort(heavier);
    const planned: Planned[] = [];
    let next = 0;
    for (const group of groups.values()) {
      const entry = plan(group);
      for (; next < loose.length && heavier(loose[next], entry) < 0; next++) planned.push(loose[next]);
      planned.push(entry);
    }
    for (; next < loose.length; next++) planned.push(loose[next]);

    const lanes = Array.from({length: tier === 'static' ? Math.min(planned.length, parallelism, 2) : 1}, (): number[] => []);
    const loads = lanes.map(() => 0);
    for (const [index, entry] of planned.entries()) {
      const lane = index < lanes.length ? index : leastLoaded(loads);
      lanes[lane].push(batches.length);
      loads[lane] += entry.estimate.durationMs;
      batches.push(entry.checks);
      batchEstimates.push(entry.estimate);
      estimatedWorkMs += entry.estimate.durationMs;
      unknownChecks += entry.estimate.unknownChecks;
      unbatched += entry.active;
      if (entry.active) launches++;
    }
    estimatedCriticalPathMs += Math.max(...loads);
    stages.push(lanes);
  }
  assertCoverage(checks, batches, stages);
  return {batches, stages, batchEstimates, estimatedWorkMs, estimatedCriticalPathMs, unknownChecks,
    launches: {unbatched, planned: launches, saved: unbatched - launches}};
}
