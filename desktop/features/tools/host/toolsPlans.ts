export interface PendingPlan<T> {
  value: T;
  expiresAt: number;
}

export const PLANS_PER_WINDOW = 8;

export function prunePlans<T>(plans: Map<number, PendingPlan<T>>, now: number): number[] {
  const expired: number[] = [];
  for (const [id, plan] of plans) {
    if (plan.expiresAt > now) continue;
    plans.delete(id);
    expired.push(id);
  }
  return expired;
}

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

export function cancelPlan<T>(plans: Map<number, PendingPlan<T>>, id: number, now: number): boolean {
  const plan = plans.get(id);
  if (!plan) return false;
  plans.delete(id);
  return plan.expiresAt > now;
}

export type Claim<T> = {status: 'ready'; value: T} | {status: 'declined'} | {status: 'stale'};

export async function claimPlan<T>(
  plans: Map<number, PendingPlan<T>>, id: number, now: number, ask: (value: T) => Promise<boolean>,
): Promise<Claim<T>> {
  const plan = plans.get(id);
  if (!plan || plan.expiresAt <= now) {
    plans.delete(id);
    return {status: 'stale'};
  }
  const accepted = await ask(plan.value);
  const current = plans.get(id);
  if (current !== plan) return {status: 'stale'};
  plans.delete(id);
  if (plan.expiresAt <= Date.now()) return {status: 'stale'};
  return accepted ? {status: 'ready', value: plan.value} : {status: 'declined'};
}
