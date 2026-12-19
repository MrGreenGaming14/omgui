export type UsageMode = 'history' | 'live';

export interface UsageLimit {
  label: string;
  window: string;
  fraction: number | null;
  resetsAt: number | null;
  reportedAt: number | null;
  stale?: true;
}

export interface UsageAccount {
  label: string;
  status: 'report' | 'signed-in' | 'unlinked-report' | 'unlinked-sign-in';
  limits: UsageLimit[];
  savedResets: number;
  usableResets: number;
  resetUnavailable?: 'invalid-credential' | 'refresh-required';
  resetExpiresAt?: number;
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
export interface SessionUsageMetric {
  value: number | null;
  partial: boolean;
}

export interface SessionUsage {
  cost: SessionUsageMetric;
  tokens: SessionUsageMetric;
}

export interface UsageApi {
  usageReport(mode: UsageMode, refresh: boolean): Promise<UsageReport>;
  usageRedeemReset(target: string): Promise<void>;
  sessionUsage(id: string): Promise<SessionUsage>;
}
