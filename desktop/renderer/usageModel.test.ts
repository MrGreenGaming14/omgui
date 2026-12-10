import assert from 'node:assert/strict';
import {test} from 'node:test';
import {USAGE_REFRESH_MS, type UsageAccount, type UsageLimit} from '../shared/usage';
import {percent, resetCaption, usagePeaks} from './usageModel';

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
