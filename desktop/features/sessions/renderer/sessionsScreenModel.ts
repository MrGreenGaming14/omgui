import type {SessionRow} from '../../../app/shared/api';
import {formatRelativeTime, historyFilter} from '../../../ui/history';
import {sessionTitle} from '../shared/api';

const NON_EXPORTABLE_HARNESSES = new Set(['acp', 'omp2']);

export const filterSessions = historyFilter<SessionRow>(
  row => row.id,
  row => `${sessionTitle(row)} ${row.project ?? ''} ${row.harness ?? ''} ${row.id}`,
);

export function sessionStatusLabel(row: SessionRow, isPinned: boolean): string | null {
  if (row.waiting) return 'Needs you';
  if (row.working) return 'Running';
  if (row.done) return 'Done';
  if (isPinned) return 'Pinned';
  return null;
}

export function canExportNativeSession(row: SessionRow | undefined): boolean {
  return Boolean(row?.harness && !NON_EXPORTABLE_HARNESSES.has(row.harness));
}

export function formatSessionMeta(row: SessionRow, nowMs: number, isPinned: boolean): string {
  const parts = [
    row.project?.trim() || 'No project',
    row.harness ?? 'Unknown harness',
    formatRelativeTime(row.updated, nowMs),
  ];
  const status = sessionStatusLabel(row, isPinned);
  if (status) parts.push(status);
  return parts.join(' · ');
}

export function resolveExportTarget(
  rows: readonly SessionRow[],
  activeSessionId: string | null,
  selectedSessionId: string | null,
): SessionRow | undefined {
  const targetId = selectedSessionId ?? activeSessionId;
  if (!targetId) return undefined;
  return rows.find(row => row.id === targetId);
}
