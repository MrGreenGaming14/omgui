import type {SessionUsage, SessionUsageMetric} from './api';

export const USAGE_REFRESH_MS = 300_000;

export function parseSessionUsage(json: string): SessionUsage {
  const value = JSON.parse(json) as Record<string, unknown>;
  const metric = (key: 'cost' | 'tokens'): SessionUsageMetric => {
    const row = value?.[key] as Record<string, unknown> | undefined;
    if (!row || typeof row.partial !== 'boolean' ||
      !(row.value === null || typeof row.value === 'number' && Number.isFinite(row.value) && row.value >= 0 &&
        (key === 'cost' || Number.isSafeInteger(row.value)))) {
      throw new TypeError('Invalid session usage');
    }
    return {value: row.value as number | null, partial: row.partial};
  };
  return {cost: metric('cost'), tokens: metric('tokens')};
}
