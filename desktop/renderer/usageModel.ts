import {USAGE_REFRESH_MS, type UsageAccount, type UsageLimit, type UsageReport} from '../shared/usage';

export const usageWindows = ['5h', '7d'] as const;
type Peak = {fraction: number; stale: boolean};
export type UsagePeaks = Record<(typeof usageWindows)[number], Peak | null>;

export function isStale(limit: UsageLimit, now: number) {
  return (limit.reportedAt !== null && now - limit.reportedAt >= USAGE_REFRESH_MS) ||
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
      windows[window] = {fraction, stale};
    }
  }
  return windows;
}

export function* usageAccounts(report: UsageReport | undefined): Iterable<UsageAccount> {
  if (!report) return;
  for (const provider of report.providers) yield* provider.accounts;
}

export function percent(fraction: number) {
  return `${Math.round(fraction * 100)}%`;
}

export function resetCaption(at: number, now: number) {
  if (at <= now) return 'Reported reset time passed';
  const mins = Math.floor((at - now) / 60_000);
  if (mins === 0) return 'Resets in less than a minute';
  const h = Math.floor(mins / 60);
  if (h >= 24) return `Resets in ${Math.floor(h / 24)}d ${h % 24}h`;
  return `Resets in ${h ? `${h}h ` : ''}${mins % 60}m`;
}
