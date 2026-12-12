import assert from 'node:assert/strict';
import {test} from 'node:test';
import {addPlan, cancelPlan, claimPlan, prunePlans, type PendingPlan} from './toolsPlans';

function plans(...entries: [number, string, number][]): Map<number, PendingPlan<string>> {
  const map = new Map<number, PendingPlan<string>>();
  for (const [id, value, expiresAt] of entries) map.set(id, {value, expiresAt});
  return map;
}

test('two plans shown in one window confirm independently', async () => {
  const future = Date.now() + 60_000;
  const pending = plans([1, 'install omp', future], [2, 'update claude', future]);
  const asked: string[] = [];
  const first = await claimPlan(pending, 1, 0, async value => {
    asked.push(value);
    return true;
  });
  assert.deepEqual(first, {status: 'ready', value: 'install omp'});
  assert.equal(pending.has(2), true, 'confirming one plan leaves the other pending');
  const second = await claimPlan(pending, 2, 0, async value => {
    asked.push(value);
    return true;
  });
  assert.deepEqual(second, {status: 'ready', value: 'update claude'});
  assert.deepEqual(asked, ['install omp', 'update claude']);
  assert.equal(pending.size, 0);
});

test('canceling one plan keeps the other usable', async () => {
  const future = Date.now() + 60_000;
  const pending = plans([1, 'install omp', future], [2, 'update claude', future]);
  assert.equal(cancelPlan(pending, 1, 0), true);
  assert.equal(cancelPlan(pending, 1, 0), false, 'a canceled plan cannot be canceled again');
  let asked = 0;
  assert.deepEqual(await claimPlan(pending, 1, 0, async () => {
    asked++;
    return true;
  }), {status: 'stale'});
  assert.equal(asked, 0, 'a canceled plan never opens a dialog');
  assert.deepEqual(await claimPlan(pending, 2, 0, async () => true), {status: 'ready', value: 'update claude'});
});

test('a plan canceled while its dialog is open is stale and runs nothing', async () => {
  const pending = plans([7, 'remove claude', Date.now() + 60_000]);
  let release: (confirmed: boolean) => void = () => {};
  const dialog = new Promise<boolean>(resolve => { release = resolve; });
  const claim = claimPlan(pending, 7, 0, () => dialog);
  assert.equal(cancelPlan(pending, 7, 0), true);
  release(true);
  assert.deepEqual(await claim, {status: 'stale'});
});

test('a late confirmation cannot run a plugin twice or consume the next preview', async () => {
  const future = Date.now() + 60_000;
  const pending = plans([1, 'install in orchard', future]);
  const late = await claimPlan(pending, 1, 0, async () => {
    const first = await claimPlan(pending, 1, 0, async () => true);
    assert.deepEqual(first, {status: 'ready', value: 'install in orchard'});
    addPlan(pending, 2, 'install in garden', Date.now(), 60_000);
    return true;
  });
  assert.deepEqual(late, {status: 'stale'});
  assert.deepEqual(await claimPlan(pending, 2, 0, async () => true), {status: 'ready', value: 'install in garden'});
});

test('declining keeps the plan, expiry refuses it, and the window cap evicts the oldest', async () => {
  const future = Date.now() + 60_000;
  const pending = plans([1, 'first', future]);
  assert.deepEqual(await claimPlan(pending, 1, 0, async () => false), {status: 'declined'});
  assert.equal(pending.has(1), true, 'a declined plan stays available');
  assert.deepEqual(await claimPlan(pending, 1, future + 1, async () => true), {status: 'stale'});
  assert.equal(pending.has(1), false);

  const capped = new Map<number, PendingPlan<string>>();
  assert.deepEqual(addPlan(capped, 1, 'a', 0, 100, 2), []);
  assert.deepEqual(addPlan(capped, 2, 'b', 0, 100, 2), []);
  assert.deepEqual(addPlan(capped, 3, 'c', 0, 100, 2), [1]);
  assert.deepEqual([...capped.keys()], [2, 3]);

  const expiring = plans([1, 'old', 50], [2, 'live', 500]);
  assert.deepEqual(prunePlans(expiring, 100), [1]);
  assert.deepEqual([...expiring.keys()], [2]);
});
