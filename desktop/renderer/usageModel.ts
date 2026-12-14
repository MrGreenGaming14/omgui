import {USAGE_REFRESH_MS, type UsageAccount, type UsageLimit, type UsageProvider, type UsageReport} from '../shared/usage';

export const usageWindows = ['5h', '7d'] as const;
type Peak = {fraction: number; stale: boolean; fallbackAt?: number};
export type UsagePeaks = Record<(typeof usageWindows)[number], Peak | null>;

export function isStale(limit: UsageLimit, now: number) {
  return limit.stale === true || (limit.reportedAt !== null && now - limit.reportedAt >= USAGE_REFRESH_MS) ||
    (limit.resetsAt !== null && limit.resetsAt <= now);
}

/** Independent quotas cannot be added; use the highest reported value for each window. */
export function usagePeaks(accounts: Iterable<UsageAccount>, now: number) {
  const windows: UsagePeaks = {'5h': null, '7d': null};
  for (const account of accounts) for (const limit of account.limits) {
    const {window, fraction} = limit;
    if ((window !== '5h' && window !== '7d') || fraction === null) continue;
    const old = windows[window];
    const stale = isStale(limit, now);
    if (!old || fraction > old.fraction || (fraction === old.fraction && old.stale && !stale)) {
      windows[window] = limit.stale && limit.reportedAt !== null
        ? {fraction, stale, fallbackAt: limit.reportedAt}
        : {fraction, stale};
    }
  }
  return windows;
}

export function* usageAccounts(report: UsageReport | undefined): Iterable<UsageAccount> {
  if (!report) return;
  for (const provider of report.providers) yield* provider.accounts;
}

export function percent(fraction: number) {
  const rounded = Math.round(fraction * 100);
  return fraction > 0 && rounded === 0 ? '<1%' : `${rounded}%`;
}

export interface UsageSelection {
  provider: UsageProvider;
  account: UsageAccount;
}

/** History and live reports may reorder rows. Never join masked duplicates by position. */
export function selectedAccount(selection: UsageSelection, report?: UsageReport): UsageAccount | undefined {
  const provider = report?.providers.find(row => row.id === selection.provider.id);
  if (!provider) return;
  if (provider === selection.provider) return selection.account;
  const {label} = selection.account;
  if (selection.provider.accounts.some(row => row !== selection.account && row.label === label)) return;
  let match: UsageAccount | undefined;
  for (const row of provider.accounts) {
    if (row.label !== label) continue;
    if (match) return;
    match = row;
  }
  return match;
}

export function reportedAge(at: number, now: number) {
  const mins = Math.floor((now - at) / 60_000);
  if (mins <= 0) return 'less than a minute ago';
  const h = Math.floor(mins / 60);
  if (h >= 24) return `${Math.floor(h / 24)}d ${h % 24}h ago`;
  return `${h ? `${h}h ` : ''}${mins % 60}m ago`;
}

export function resetCaption(at: number, now: number) {
  if (at <= now) return 'Reported reset time passed';
  const mins = Math.floor((at - now) / 60_000);
  if (mins === 0) return 'Resets in less than a minute';
  const h = Math.floor(mins / 60);
  if (h >= 24) return `Resets in ${Math.floor(h / 24)}d ${h % 24}h`;
  return `Resets in ${h ? `${h}h ` : ''}${mins % 60}m`;
}
