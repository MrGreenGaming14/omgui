import assert from 'node:assert/strict';
import {test} from 'node:test';
import {addPlan, cancelPlan, claimPlan, prunePlans, type PendingPlan} from './toolsPlans';

const now = 100;
const future = 200;
const noDialog = async () => assert.fail('a stale plan must not open a confirmation');

function plans(...entries: [number, string, number][]): Map<number, PendingPlan<string>> {
  const map = new Map<number, PendingPlan<string>>();
  for (const [id, value, expiresAt] of entries) map.set(id, {value, expiresAt});
  return map;
}

test('confirming, canceling and declining consume only the selected plan', async t => {
  t.mock.method(Date, 'now', () => now);
  const pending = plans([1, 'install omp', future], [2, 'update claude', future], [3, 'remove codex', future]);
  const ask = t.mock.fn(async (value: string) => value !== 'remove codex');
  assert.deepEqual(await claimPlan(pending, 1, now, ask), {status: 'ready', value: 'install omp'});
  assert.equal(cancelPlan(pending, 2, now), true);
  assert.equal(cancelPlan(pending, 2, now), false);
  assert.deepEqual(await claimPlan(pending, 3, now, ask), {status: 'declined'});
  assert.deepEqual(ask.mock.calls.map(call => call.arguments[0]), ['install omp', 'remove codex']);
  for (const id of [1, 2, 3]) assert.deepEqual(await claimPlan(pending, id, now, noDialog), {status: 'stale'});
});

test('a plan canceled while its dialog is open is stale and runs nothing', async t => {
  t.mock.method(Date, 'now', () => now);
  const pending = plans([7, 'remove claude', future]);
  let release!: (confirmed: boolean) => void;
  const dialog = new Promise<boolean>(resolve => { release = resolve; });
  const claim = claimPlan(pending, 7, now, () => dialog);
  assert.equal(cancelPlan(pending, 7, now), true);
  release(true);
  assert.deepEqual(await claim, {status: 'stale'});
});

test('a late confirmation cannot run a plugin twice or consume the next preview', async t => {
  t.mock.method(Date, 'now', () => now);
  const pending = plans([1, 'install in orchard', future]);
  const late = await claimPlan(pending, 1, now, async () => {
    const first = await claimPlan(pending, 1, now, async () => true);
    assert.deepEqual(first, {status: 'ready', value: 'install in orchard'});
    addPlan(pending, 2, 'install in garden', now, 100);
    return true;
  });
  assert.deepEqual(late, {status: 'stale'});
  assert.deepEqual(await claimPlan(pending, 2, now, async () => true), {status: 'ready', value: 'install in garden'});
});

test('expired and evicted plans are stale while retained plans can run', async t => {
  t.mock.method(Date, 'now', () => now);
  const pending = plans([1, 'evicted', future], [2, 'expires now', now], [3, 'already expired', now - 1]);
  assert.deepEqual(prunePlans(pending, now - 1), [3]);
  assert.deepEqual(addPlan(pending, 4, 'retained', now, 100, 2), [1]);
  for (const id of [1, 2, 3]) assert.deepEqual(await claimPlan(pending, id, now, noDialog), {status: 'stale'});
  assert.deepEqual(await claimPlan(pending, 4, now, async () => true), {status: 'ready', value: 'retained'});
});
