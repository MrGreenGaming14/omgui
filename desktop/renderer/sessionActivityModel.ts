import {useCallback, useEffect, useLayoutEffect, useRef, useState} from 'react';
import type {
  ActivityTone,
  AgentItem,
  AgentPresence,
  BackgroundJobItem,
  BtwRecord,
  BtwSnapshot,
  HarnessAvailabilityStatus,
  HarnessDiagnostic,
  SessionActivitySnapshot,
  SessionTreeRow,
} from '../shared/sessionActivity';

export const AGENT_TAIL_LINES = 200;
const FEED_FALLBACK_MS = 5_000;
// Activity snapshots clone and project a live session; bound their refresh rate
// even when the journal publishes several changes in one animation frame.
const FEED_REFRESH_MS = 200;

interface SnapshotState<T> {
  snapshot?: T;
  error?: string;
}

type ChangeScope<T> = 'all' | 'selected'
  | ((snapshot: T | undefined, changed: readonly string[], removed: readonly string[]) => boolean);

// Consumers are keyed by session ID: snapshot state and actions belong to one selection.
export function useSessionSnapshot<T>(
  sessionId: string | null,
  shown: boolean,
  load: (sessionId: string) => Promise<T>,
  scope: ChangeScope<T>,
  pollInterval?: (snapshot: T | undefined) => number | undefined,
) {
  const [current, setCurrent] = useState<SnapshotState<T>>({});
  const requestRef = useRef<(() => void) | undefined>(undefined);
  const updateVersion = useRef(0);
  const refresh = useCallback(() => requestRef.current?.(), []);
  const updateSnapshot = useCallback((update: (snapshot: T) => T) => {
    updateVersion.current++;
    setCurrent(prev => prev.snapshot === undefined ? prev : {...prev, snapshot: update(prev.snapshot)});
    refresh();
  }, [refresh]);

  useEffect(() => {
    if (!shown || !sessionId) return;
    const id: string = sessionId;
    let active = true;
    let running = false;
    let queued = false;
    let disconnected = false;
    let snapshot: T | undefined;
    let timer: number | undefined;
    let feedTimer: number | undefined;
    let lastReadAt = -Infinity;
    function clearTimer() {
      window.clearTimeout(timer);
      timer = undefined;
    }

    function schedulePoll() {
      if (!active || running || queued || timer !== undefined) return;
      const interval = pollInterval?.(snapshot) ?? (disconnected ? FEED_FALLBACK_MS : undefined);
      if (interval === undefined) return;
      timer = window.setTimeout(() => {
        timer = undefined;
        request();
      }, interval);
    }

    async function run() {
      if (!active) return;
      queued = false;
      running = true;
      lastReadAt = performance.now();
      clearTimer();
      const version = updateVersion.current;
      try {
        const next = await load(id);
        if (active && version === updateVersion.current) {
          snapshot = next;
          setCurrent({snapshot: next});
        }
      } catch (error) {
        if (active && version === updateVersion.current) {
          setCurrent(prev => ({...prev, error: errorMessage(error)}));
        }
      } finally {
        running = false;
        if (active && queued) queueMicrotask(run);
        else schedulePoll();
      }
    }

    function request() {
      if (!active || queued) return;
      queued = true;
      if (!running) queueMicrotask(run);
    }

    function requestFromFeed() {
      if (feedTimer !== undefined) return;
      const delay = Math.max(0, lastReadAt + FEED_REFRESH_MS - performance.now());
      if (!delay) {
        request();
      } else {
        feedTimer = window.setTimeout(() => {
          feedTimer = undefined;
          request();
        }, delay);
      }
    }

    requestRef.current = request;
    const unsubscribe = window.omgui.watchSessionChanges(changes => {
      if (!active) return;
      if (changes === null) {
        disconnected = true;
        schedulePoll();
        return;
      }
      const recovering = disconnected;
      disconnected = false;
      const {changed, removed, resync} = changes;
      // Lineage and jobs cannot change in an append-only assistant text batch.
      const selectedChanged = changed.includes(id)
        && (scope !== 'selected' || !changes.deltas?.some(delta => delta.session === id));
      if (recovering || resync || selectedChanged || removed.includes(id)
          || (scope === 'all' && (changed.length > 0 || removed.length > 0))
          || (typeof scope === 'function' && scope(running ? undefined : snapshot, changed, removed))) {
        requestFromFeed();
      }
    });
    window.addEventListener('focus', request);
    request();
    return () => {
      active = false;
      requestRef.current = undefined;
      unsubscribe();
      window.removeEventListener('focus', request);
      clearTimer();
      window.clearTimeout(feedTimer);
    };
  }, [sessionId, shown, load, scope, pollInterval]);

  return {current, refresh, updateSnapshot};
}

const loadActivity = (id: string) => window.omgui.sessionActivity(id);

function affectsAgents(
  snapshot: SessionActivitySnapshot | undefined,
  changed: readonly string[],
  removed: readonly string[],
): boolean {
  if (!snapshot) return changed.length > 0 || removed.length > 0;
  return snapshot.agents.some(({childSessionId: id}) => id !== undefined
    && (changed.includes(id) || removed.includes(id)));
}

function pollDelegatedPresence(snapshot: SessionActivitySnapshot | undefined): number | undefined {
  // A bound child's driver can change its pending-input state without a journal event.
  if (snapshot?.agents.some(agent => agent.childSessionId && agent.presence !== 'asleep')) return 2_500;
}

export function useSessionActivity(sessionId: string | null, shown: boolean, includeChildState = true) {
  return useSessionSnapshot(sessionId, shown, loadActivity,
    includeChildState ? affectsAgents : 'selected', includeChildState ? pollDelegatedPresence : undefined);
}

// Async actions must not change the workbench selection after their panel has gone away.
export function usePanelNavigationGuard() {
  const active = useRef(false);
  useLayoutEffect(() => {
    active.current = true;
    return () => { active.current = false; };
  }, []);
  return active;
}

export function errorMessage(error: unknown): string {
  return error instanceof Error && error.message ? error.message : String(error);
}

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

const secondsFormat = new Intl.NumberFormat(undefined, {maximumFractionDigits: 2});

export function formatTimelineDuration(ms: number): string {
  return ms >= 1000 && ms < 60_000 ? `${secondsFormat.format(ms / 1000)}s` : formatDurationMs(ms);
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
