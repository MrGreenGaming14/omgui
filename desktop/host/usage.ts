import {randomUUID} from 'node:crypto';
import {USAGE_REFRESH_MS, usageRequests, type UsageMode, type UsageReport} from '../shared/usage';
import type {DesktopHandle} from './feature-host';

export interface UsageNative {
  usageReport(dataDir: string, mode: UsageMode): Promise<string>;
  usageRedeemReset(dataDir: string, target: string): Promise<void>;
}

interface Reading {
  report?: UsageReport;
  until: number;
  pending?: Promise<UsageReport>;
}

// Share reads across windows so opening a detached page or a compact sidebar
// does not launch its own native probes. Live usage is only requested by details.
export function registerUsage(handle: DesktopHandle, native: UsageNative, dataDir: string) {
  const readings: Record<UsageMode, Reading> = {history: {until: 0}, live: {until: 0}};
  let resetTickets = new Map<string, string>();
  let spending: Promise<void> | undefined;

  handle(usageRequests.usageReport, async (_window, mode, refresh) => {
    if (spending) await spending.catch(() => {});
    const state = readings[mode];
    if (state.pending) return state.pending;
    const now = Date.now();
    if (!refresh && state.report && now < state.until) return state.report;
    if (mode === 'live') resetTickets.clear();
    state.pending = (async () => {
      let report: UsageReport;
      try {
        report = JSON.parse(await native.usageReport(dataDir, mode)) as UsageReport;
      } catch {
        report = {
          generatedAt: null, providers: [], showSummary: state.report?.showSummary ?? true,
          reportError: 'Could not read usage.',
        };
      }
      if (mode === 'live') {
        const tickets = new Map<string, string>();
        for (const provider of report.providers) for (const account of provider.accounts) {
          const target = account.resetTarget;
          account.resetTarget = null;
          if (report.reportError || !target) continue;
          const ticket = randomUUID();
          tickets.set(ticket, target);
          account.resetTarget = ticket;
        }
        resetTickets = tickets;
        if (!report.reportError) readings.history.until = 0;
      }
      state.report = report;
      state.until = now + USAGE_REFRESH_MS;
      return report;
    })();
    try {
      return await state.pending;
    } finally {
      state.pending = undefined;
    }
  });

  handle(usageRequests.usageRedeemReset, async (_window, ticket) => {
    const target = resetTickets.get(ticket);
    if (spending || Date.now() >= readings.live.until || !target) {
      throw new Error('This reset is no longer available. Refresh usage and try again.');
    }
    resetTickets.clear();
    readings.live.until = 0;
    readings.history.until = 0;
    spending = native.usageRedeemReset(dataDir, target);
    try {
      await spending;
    } finally {
      spending = undefined;
    }
  });
}
