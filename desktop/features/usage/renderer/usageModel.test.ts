import assert from 'node:assert/strict';
import {test} from 'node:test';
import {USAGE_REFRESH_MS} from '../shared/usage';
import type {UsageAccount, UsageLimit, UsageProvider} from '../shared/api';
import {percent, reportedAge, resetCaption, selectedAccount, usagePeaks} from './usageModel';

const now = 1_801_000_000_000;

function limit(window: string, fraction: number | null, timestamps: Partial<Pick<UsageLimit, 'resetsAt' | 'reportedAt'>> = {}): UsageLimit {
  return {window, label: window, fraction, resetsAt: null, reportedAt: now, ...timestamps};
}

function account(...limits: UsageLimit[]): UsageAccount {
  return {label: 'Subscription', status: 'report', limits, savedResets: 0, usableResets: 0, resetTarget: null};
}

test('takes the highest reported value independently for each quota window', () => {
  const peaks = usagePeaks([
    account(limit('5h', 0.14), limit('7d', 0.50), limit('1d', 0.98)),
    account(limit('5h', null), limit('7d', 0.81)),
    account(limit('5h', 0.48), limit('7d', 0.22)),
  ], now);
  assert.deepEqual(peaks, {'5h': {fraction: 0.48, stale: false}, '7d': {fraction: 0.81, stale: false}});
});

test('does not substitute a guessed zero for an unreported or expired window', () => {
  const result = usagePeaks([
    account(limit('5h', 0.74, {resetsAt: now})),
    account(limit('5h', 0), limit('7d', null)),
  ], now);
  assert.deepEqual(result, {'5h': {fraction: 0.74, stale: true}, '7d': null});
  assert.deepEqual(usagePeaks([account(limit('7d', 0))], now)['7d'], {fraction: 0, stale: false});
  assert.equal(resetCaption(now - 1, now), 'Reported reset time passed');
});

test('uses the fresh observation when equal, and does not round excess usage down to 100%', () => {
  const result = usagePeaks([
    account(limit('7d', 1.22, {reportedAt: now - USAGE_REFRESH_MS})),
    account(limit('7d', 1.22, {reportedAt: now - 1})),
  ], now);
  assert.deepEqual(result['7d'], {fraction: 1.22, stale: false});
  assert.equal(percent(result['7d']!.fraction), '122%');
});

test('marks a failed refresh stale even before the snapshot ages out', () => {
  const fallback = {...limit('7d', 0.42, {reportedAt: now - 30_000}), stale: true} as const;
  const peak = usagePeaks([account(fallback)], now)['7d'];
  assert.deepEqual(peak, {fraction: 0.42, stale: true, fallbackAt: fallback.reportedAt});
  assert.equal(reportedAge(peak!.fallbackAt!, now), 'less than a minute ago');
  assert.equal(reportedAge(peak!.fallbackAt!, now + 90_000), '2m ago');
});

test('reserves zero percent for a measured zero', () => {
  assert.deepEqual([0, Number.MIN_VALUE, 0.004, 0.005, 0.38].map(percent), ['0%', '<1%', '<1%', '1%', '38%']);
});

test('locates the selected account across reports without guessing among masked duplicates', () => {
  const amber = {...account(), label: 'Amber'};
  const silver = {...account(), label: 'Silver'};
  const provider: UsageProvider = {id: 'codex', name: 'Codex', accounts: [amber, silver], capacity: null};
  const selection = {provider, account: amber};
  const report = (...providers: UsageProvider[]) => ({providers, generatedAt: null, showSummary: true, reportError: null});
  const updated = {...amber};
  assert.equal(selectedAccount(selection, report({...provider, id: 'other'})), undefined);
  assert.equal(selectedAccount(selection, report({...provider, accounts: [silver, updated]})), updated);
  const duplicates = {...provider, accounts: [updated, amber]};
  assert.equal(selectedAccount(selection, report(duplicates)), undefined);
  assert.equal(selectedAccount({provider: duplicates, account: amber}, report(provider)), undefined);
  assert.equal(selectedAccount({provider: duplicates, account: amber}, report(duplicates)), amber);
});
