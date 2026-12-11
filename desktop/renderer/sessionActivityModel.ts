import type {
  ActivityTone,
  AgentItem,
  AgentPresence,
  BackgroundJobItem,
  BtwRecord,
  BtwSnapshot,
  HarnessAvailabilityStatus,
  HarnessDiagnostic,
  SessionTreeRow,
} from '../shared/sessionActivity';

export const AGENT_TAIL_LINES = 200;
export const ACTIVITY_ACTIVE_POLL_MS = 800;
export const ACTIVITY_IDLE_POLL_MS = 2500;
export const TREE_POLL_MS = 2000;
export const BTW_ACTIVE_POLL_MS = 350;
export const BTW_IDLE_POLL_MS = 1800;

export type AgentPresenceCounts = Record<AgentPresence, number>;

export function agentCountsByPresence(agents: readonly AgentItem[]): AgentPresenceCounts {
  const counts: AgentPresenceCounts = {live: 0, idle: 0, asleep: 0};
  for (const agent of agents) {
    counts[agent.presence]++;
  }
  return counts;
}

export function filterAgentsByPresence(
  agents: readonly AgentItem[],
  presence: AgentPresence,
): AgentItem[] {
  return agents.filter(agent => agent.presence === presence);
}

export function chooseInitialAgentPresence(agents: readonly AgentItem[]): AgentPresence {
  const counts = agentCountsByPresence(agents);
  if (counts.live > 0) return 'live';
  if (counts.idle > 0) return 'idle';
  if (counts.asleep > 0) return 'asleep';
  return 'live';
}

export function runningJobCount(jobs: readonly BackgroundJobItem[]): number {
  let count = 0;
  for (const job of jobs) {
    if (job.running) count++;
  }
  return count;
}

export interface OutputTailView {
  shown: string;
  totalLines: number;
  truncated: boolean;
}

export function tailLines(output: string, maxLines = AGENT_TAIL_LINES): OutputTailView {
  if (!output) {
    return {shown: '', totalLines: 0, truncated: false};
  }
  const lines = output.split(/\r?\n/);
  if (lines.length <= maxLines) {
    return {shown: output, totalLines: lines.length, truncated: false};
  }
  return {
    shown: lines.slice(-maxLines).join('\n'),
    totalLines: lines.length,
    truncated: true,
  };
}

export function formatDurationMs(elapsedMs?: number): string {
  if (elapsedMs === undefined || !Number.isFinite(elapsedMs) || elapsedMs < 0) return '';
  if (elapsedMs < 1000) return `${Math.round(elapsedMs)}ms`;
  const totalSeconds = Math.floor(elapsedMs / 1000);
  if (totalSeconds < 60) return `${totalSeconds}s`;
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  if (minutes < 60) return seconds > 0 ? `${minutes}m ${seconds}s` : `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  const remMinutes = minutes % 60;
  return remMinutes > 0 ? `${hours}h ${String(remMinutes).padStart(2, '0')}m` : `${hours}h`;
}

export function formatTimestampMs(timestampMs?: number): string {
  if (timestampMs === undefined || !Number.isFinite(timestampMs) || timestampMs <= 0) return '';
  try {
    return new Date(timestampMs).toLocaleTimeString([], {
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
    });
  } catch {
    return String(timestampMs);
  }
}

export function toneClassName(tone: ActivityTone): string {
  switch (tone) {
    case 'accent': return 'activity-tone-accent';
    case 'ok': return 'activity-tone-ok';
    case 'warn': return 'activity-tone-warn';
    case 'danger': return 'activity-tone-danger';
    case 'muted': return 'activity-tone-muted';
  }
}

export function toggleSessionCollapsed(
  collapsed: ReadonlySet<string>,
  sessionId: string,
): Set<string> {
  const next = new Set(collapsed);
  if (next.has(sessionId)) next.delete(sessionId);
  else next.add(sessionId);
  return next;
}

export function visibleTreeRows(
  rows: readonly SessionTreeRow[],
  collapsedIds: ReadonlySet<string>,
): SessionTreeRow[] {
  const visible: SessionTreeRow[] = [];
  let skipAboveDepth: number | null = null;
  for (const row of rows) {
    if (skipAboveDepth !== null) {
      if (row.depth > skipAboveDepth) continue;
      skipAboveDepth = null;
    }
    visible.push(row);
    if (row.kind === 'session' && row.hasChildren && collapsedIds.has(row.sessionId)) {
      skipAboveDepth = row.depth;
    }
  }
  return visible;
}

export function isBtwRecordRunning(record: Pick<BtwRecord, 'status' | 'followUps'>): boolean {
  if (record.status === 'running') return true;
  return record.followUps.some(turn => turn.status === 'running');
}

export function isBtwBusy(snapshot?: Pick<BtwSnapshot, 'running' | 'records'> | null): boolean {
  if (!snapshot) return false;
  return snapshot.running || snapshot.records.some(isBtwRecordRunning);
}

export function canAskBtw(
  snapshot: Pick<BtwSnapshot, 'available' | 'bound'> | null | undefined,
  question: string,
): boolean {
  return Boolean(snapshot?.available && snapshot?.bound && question.trim().length > 0);
}

export function btwUnavailableMessage(
  snapshot: Pick<BtwSnapshot, 'available' | 'bound' | 'reason'> | null | undefined,
): string {
  if (!snapshot) return 'Loading side questions…';
  if (!snapshot.available) return snapshot.reason ?? 'Side questions need an omp session';
  if (!snapshot.bound) return snapshot.reason ?? 'Send a message first to start this session';
  return '';
}

export function upsertBtwRecord(
  records: readonly BtwRecord[],
  updated: BtwRecord,
): BtwRecord[] {
  const index = records.findIndex(record => record.id === updated.id);
  if (index < 0) return [updated, ...records];
  const next = records.slice();
  next[index] = updated;
  return next;
}

export function harnessStatusPresentation(status: HarnessAvailabilityStatus): {
  label: string;
  tone: ActivityTone;
} {
  switch (status) {
    case 'ready': return {label: 'Ready', tone: 'ok'};
    case 'notInstalled': return {label: 'Not installed', tone: 'danger'};
    case 'unreachable': return {label: 'Unreachable', tone: 'warn'};
    case 'incompatible': return {label: 'Incompatible', tone: 'warn'};
    case 'failed': return {label: 'Check failed', tone: 'danger'};
    case 'unknown': return {label: 'Unchecked', tone: 'muted'};
  }
}

export function syncExecutableDrafts(
  previous: Readonly<Record<string, string>>,
  harnesses: readonly Pick<HarnessDiagnostic, 'id' | 'configured'>[],
  dirtyIds: ReadonlySet<string> = new Set(),
): Record<string, string> {
  const next: Record<string, string> = {};
  for (const harness of harnesses) {
    if (dirtyIds.has(harness.id) && harness.id in previous) {
      next[harness.id] = previous[harness.id];
    } else {
      next[harness.id] = harness.configured ?? '';
    }
  }
  return next;
}

export function isExecutableDirty(
  harness: Pick<HarnessDiagnostic, 'configured'>,
  draftValue: string | undefined,
): boolean {
  return (draftValue ?? '').trim() !== (harness.configured ?? '').trim();
}
