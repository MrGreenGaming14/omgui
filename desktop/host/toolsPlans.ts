/**
 * Plans for plugin actions the host has shown but not run yet. One window can hold several plans at
 * once (Configs and a docked Tools tile share a BrowserWindow), so every operation names the opaque
 * plan ID it applies to. Nothing here talks to Electron, a provider, or a harness.
 */
export interface PendingPlan<T> {
  value: T;
  expiresAt: number;
}

/** Older pending plans are dropped before they can pile up; the TTL drops the rest. */
export const PLANS_PER_WINDOW = 8;

/** Drops every expired plan and returns their IDs. */
export function prunePlans<T>(plans: Map<number, PendingPlan<T>>, now: number): number[] {
  const expired: number[] = [];
  for (const [id, plan] of plans) {
    if (plan.expiresAt > now) continue;
    plans.delete(id);
    expired.push(id);
  }
  return expired;
}

/** Stores a plan and returns the IDs evicted to stay within `cap` (oldest insertion first). */
export function addPlan<T>(plans: Map<number, PendingPlan<T>>, id: number, value: T, now: number, ttl: number, cap = PLANS_PER_WINDOW): number[] {
  plans.set(id, {value, expiresAt: now + ttl});
  const evicted: number[] = [];
  for (const key of plans.keys()) {
    if (plans.size <= cap) break;
    evicted.push(key);
    plans.delete(key);
  }
  return evicted;
}

/** Removes exactly one plan; returns whether it was still unexpired. */
export function cancelPlan<T>(plans: Map<number, PendingPlan<T>>, id: number, now: number): boolean {
  const plan = plans.get(id);
  if (!plan) return false;
  plans.delete(id);
  return plan.expiresAt > now;
}

export type Claim<T> = {status: 'ready'; value: T} | {status: 'declined'} | {status: 'stale'};

/**
 * Asks the user to confirm one plan, then checks again that the plan is still the same unexpired
 * entry before consuming it. A declined dialog leaves the plan in place; a stale one runs nothing.
 */
export async function claimPlan<T>(
  plans: Map<number, PendingPlan<T>>, id: number, now: number, ask: (value: T) => Promise<boolean>,
): Promise<Claim<T>> {
  const plan = plans.get(id);
  if (!plan || plan.expiresAt <= now) {
    plans.delete(id);
    return {status: 'stale'};
  }
  if (!await ask(plan.value)) return {status: 'declined'};
  const current = plans.get(id);
  if (!current || current.expiresAt <= Date.now()) {
    plans.delete(id);
    return {status: 'stale'};
  }
  plans.delete(id);
  return {status: 'ready', value: current.value};
}
