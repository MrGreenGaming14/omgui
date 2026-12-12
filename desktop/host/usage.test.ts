import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {BrowserWindow} from 'electron';
import {USAGE_REFRESH_MS, usageRequests, type UsageReport} from '../shared/usage';
import type {DesktopHandle} from './feature-host';
import {registerUsage, type UsageNative} from './usage';

const dataDir = '/fixture';
const empty: UsageReport = {generatedAt: null, showSummary: true, reportError: null, providers: []};
const rawTarget = 'anthropic/420';
const redeemable: UsageReport = {
  ...empty,
  providers: [{id: 'anthropic', name: 'Anthropic', capacity: null, accounts: [{
    label: 'Personal', status: 'report', limits: [], savedResets: 1, usableResets: 1, resetTarget: rawTarget,
    resetExpiresAt: Date.now() + USAGE_REFRESH_MS,
  }]}],
};

function setup(native: UsageNative) {
  const handlers = new Map<string, (window: BrowserWindow, args: unknown[]) => Promise<unknown>>();
  const handle: DesktopHandle = (request, run) => handlers.set(request.channel, async (window, args) => run(window, ...request.parse(args)));
  registerUsage(handle, native, dataDir);
  return (window: number, channel: string, ...args: unknown[]) => handlers.get(channel)!({id: window} as BrowserWindow, args);
}

test('history reads share a pending and cached result across windows without starting live usage', async () => {
  let finish!: (value: string) => void;
  let reads = 0;
  const invoke = setup({
    usageReport: async (_dir, mode) => {
      assert.equal(mode, 'history');
      reads++;
      return new Promise(resolve => { finish = resolve; });
    },
    sessionUsage: async () => assert.fail('history read must not load a session'),
    usageRedeemReset: async () => assert.fail('unexpected reset'),
  });
  const channel = usageRequests.usageReport.channel;
  const first = invoke(1, channel, 'history', false);
  const another = invoke(2, channel, 'history', false);
  finish(JSON.stringify({...empty, generatedAt: 123}));
  await Promise.all([first, another]);
  const cached = await invoke(3, channel, 'history', false) as UsageReport;
  assert.equal(cached.generatedAt, 123);
  assert.equal(reads, 1);
});

test('a live report issues a one-use reset ticket instead of exposing a raw credential target', async () => {
  const spent: string[] = [];
  const invoke = setup({
    usageReport: async () => JSON.stringify(redeemable),
    sessionUsage: async () => assert.fail('redemption must not load a session'),
    usageRedeemReset: async (_dir, target) => { spent.push(target); },
  });
  const channel = usageRequests.usageRedeemReset.channel;
  await assert.rejects(invoke(1, channel, rawTarget), /Invalid usage reset ticket/);
  const report = await invoke(1, usageRequests.usageReport.channel, 'live', true) as UsageReport;
  assert.ok(!JSON.stringify(report).includes(rawTarget));
  const ticket = report.providers[0].accounts[0].resetTarget;
  await invoke(1, channel, ticket);
  await assert.rejects(invoke(1, channel, ticket), /no longer available/);
  assert.deepEqual(spent, [rawTarget]);
});

test('saved session usage reads the selected journal without probing account quotas or a harness', async () => {
  let reads = 0;
  const id = 'session-1';
  const invoke = setup({
    usageReport: async () => assert.fail('session read must not probe usage providers'),
    usageRedeemReset: async () => assert.fail('session read must not redeem'),
    sessionUsage: async (dir, session) => {
      assert.equal(dir, dataDir);
      assert.equal(session, id);
      reads++;
      return JSON.stringify({cost: {value: null, partial: true}, tokens: {value: 0, partial: false}});
    },
  });
  assert.deepEqual(await invoke(1, usageRequests.sessionUsage.channel, id),
    {cost: {value: null, partial: true}, tokens: {value: 0, partial: false}});
  assert.equal(reads, 1);
  await assert.rejects(invoke(1, usageRequests.sessionUsage.channel, '../outside'), /Invalid session ID/);
});

test('a stale or invalid credential report has no ticket; an expired ticket cannot spend', async () => {
  const spent: string[] = [];
  let deadline = Date.now() + USAGE_REFRESH_MS;
  const invoke = setup({
    usageReport: async () => JSON.stringify({
      ...redeemable, providers: [{...redeemable.providers[0], accounts: [{
        ...redeemable.providers[0].accounts[0], resetExpiresAt: deadline,
      }]}],
    }),
    usageRedeemReset: async (_dir, target) => { spent.push(target); },
    sessionUsage: async () => assert.fail('unexpected session read'),
  });
  deadline = Date.now() - 1;
  const stale = await invoke(1, usageRequests.usageReport.channel, 'live', true) as UsageReport;
  assert.equal(stale.providers[0].accounts[0].resetTarget, null);
  assert.equal(stale.providers[0].accounts[0].resetUnavailable, 'refresh-required');
  deadline = Date.now() + USAGE_REFRESH_MS;
  const valid = await invoke(1, usageRequests.usageReport.channel, 'live', true) as UsageReport;
  const ticket = valid.providers[0].accounts[0].resetTarget!;
  const clock = Date.now;
  try {
    Date.now = () => deadline + 1;
    await assert.rejects(invoke(1, usageRequests.usageRedeemReset.channel, ticket), /no longer available/);
  } finally {
    Date.now = clock;
  }
  assert.deepEqual(spent, []);
});
