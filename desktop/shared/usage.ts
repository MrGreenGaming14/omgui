import type {Request} from './ipc';

export type UsageMode = 'history' | 'live';
export const USAGE_REFRESH_MS = 300_000;

export interface UsageLimit {
  label: string;
  window: string;
  fraction: number | null;
  resetsAt: number | null;
  reportedAt: number | null;
}

export interface UsageAccount {
  label: string;
  status: 'report' | 'signed-in' | 'unlinked-report' | 'unlinked-sign-in';
  limits: UsageLimit[];
  savedResets: number;
  usableResets: number;
  resetTarget: string | null;
}

export interface UsageProvider {
  id: string;
  name: string;
  accounts: UsageAccount[];
  capacity: string | null;
}

export interface UsageReport {
  generatedAt: number | null;
  showSummary: boolean;
  providers: UsageProvider[];
  reportError: string | null;
}

export interface UsageApi {
  usageReport(mode: UsageMode, refresh: boolean): Promise<UsageReport>;
  usageRedeemReset(target: string): Promise<void>;
}

export const usageRequests = {
  usageReport: {
    channel: 'omgui:usageReport',
    parse(args) {
      if (args.length !== 2 || (args[0] !== 'history' && args[0] !== 'live') || typeof args[1] !== 'boolean') {
        throw new TypeError('Invalid usage request');
      }
      return [args[0], args[1]];
    },
  } satisfies Request<[UsageMode, boolean]>,
  usageRedeemReset: {
    channel: 'omgui:usageRedeemReset',
    parse(args) {
      const [target] = args;
      if (args.length !== 1 || typeof target !== 'string' || !/^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/.test(target)) {
        throw new TypeError('Invalid usage reset ticket');
      }
      return [target];
    },
  } satisfies Request<[string]>,
};
