import {useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {errorMessage} from '../../../app/shared/errorMessage';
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
import {sessionStateChanged, useSessionChanges} from '../../sessions/renderer/api';

export const AGENT_TAIL_LINES = 200;
const FEED_REFRESH_MS = 200;

interface SnapshotState<T> {
  snapshot?: T;
  error?: string;
}

type ChangeScope<T> = 'all' | 'selected'
  | ((snapshot: T | undefined, changed: readonly string[], removed: readonly string[]) => boolean);

export function useSessionSnapshot<T>(
  sessionId: string | null,
  shown: boolean,
  load: ((sessionId: string) => Promise<T>) & {invalidate?: (id: string) => void},
  scope: ChangeScope<T>,
  pollInterval?: (snapshot: T | undefined) => number | undefined,
) {
  const subscribe = useSessionChanges();
  const [current, setCurrent] = useState<SnapshotState<T> & {id?: string}>({});
  const requestRef = useRef<(() => void) | undefined>(undefined);
  const updateVersion = useRef(0);
  const refresh = useCallback(() => {
    if (sessionId) load.invalidate?.(sessionId);
    requestRef.current?.();
  }, [load, sessionId]);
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
    let snapshot: T | undefined;
    let timer: number | undefined;
    let feedScheduled = false;
    let lastReadAt = -Infinity;

    function request() {
      if (!active || queued) return;
      window.clearTimeout(timer);
      timer = undefined;
      feedScheduled = false;
      queued = true;
      if (!running) queueMicrotask(run);
    }

    async function run() {
      if (!active) return;
      queued = false;
      running = true;
      lastReadAt = performance.now();
      const version = updateVersion.current;
      try {
        const next = await load(id);
        if (active && version === updateVersion.current) {
          snapshot = next;
          setCurrent({id, snapshot: next});
        }
      } catch (error) {
        if (active && version === updateVersion.current) {
          setCurrent(prev => ({id, snapshot: prev.id === id ? prev.snapshot : undefined, error: errorMessage(error)}));
        }
      } finally {
        running = false;
        if (active && queued) queueMicrotask(run);
        else if (active && timer === undefined) {
          const interval = pollInterval?.(snapshot);
          if (interval !== undefined) timer = window.setTimeout(request, interval);
        }
      }
    }

    requestRef.current = request;
    const unsubscribe = subscribe(changes => {
      load.invalidate?.(id);
      if (typeof scope === 'function' && !sessionStateChanged(changes, id)
        && !scope(running ? undefined : snapshot, changes.changed, changes.removed)) return;
      if (queued || feedScheduled) return;
      const delay = lastReadAt + FEED_REFRESH_MS - performance.now();
      if (delay <= 0) request();
      else {
        window.clearTimeout(timer);
        feedScheduled = true;
        timer = window.setTimeout(request, delay);
      }
    }, scope === 'selected' ? id : undefined);
    request();
    return () => {
      active = false;
      requestRef.current = undefined;
      unsubscribe();
      window.clearTimeout(timer);
    };
  }, [subscribe, sessionId, shown, load, scope, pollInterval]);

  return {current: current.id === sessionId ? current : {}, refresh, updateSnapshot};
}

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
  if (snapshot?.agents.some(agent => agent.childSessionId && agent.presence !== 'asleep')) return 2_500;
}

export function createActivityRead(load: (id: string) => Promise<SessionActivitySnapshot>) {
  const pending = new Map<string, Promise<SessionActivitySnapshot>>();
  function read(id: string) {
    const existing = pending.get(id);
    if (existing) return existing;
    const request = load(id).finally(() => {
      if (pending.get(id) === request) pending.delete(id);
    });
    pending.set(id, request);
    return request;
  }
  read.invalidate = (id: string) => pending.delete(id);
  return read;
}

const readActivity = createActivityRead(id => window.omgui.sessionActivity(id));

export function localActivitySession(session: string | null) {
  return session?.startsWith('peer:') ? null : session;
}

const selectedSession = {scope: 'selected', poll: undefined} as const;
export const activityRefresh = {
  agents: {scope: affectsAgents, poll: pollDelegatedPresence},
  jobs: selectedSession,
  delegated: selectedSession,
};

export function useSessionActivity(sessionId: string | null, shown: boolean, view: keyof typeof activityRefresh) {
  const {scope, poll} = activityRefresh[view];
  const {current, refresh} = useSessionSnapshot(localActivitySession(sessionId), shown, readActivity, scope, poll);
  return {current, refresh};
}

export type DelegatedChild = Pick<AgentItem, 'nodeId' | 'title' | 'harness' | 'summary' | 'waitingForInput' |
  'statusLabel' | 'canStop' | 'running' | 'output'> & {childSessionId: string; delegatedAccess: string};

export function delegatedChildren(agents: readonly AgentItem[]): DelegatedChild[] {
  return agents.filter((agent): agent is AgentItem & DelegatedChild => Boolean(agent.childSessionId && agent.delegatedAccess))
    .sort((a, b) => a.nodeId - b.nodeId);
}

export function useDelegatedChildren({session, visible}: {session: string | null; visible: boolean}) {
  const {current, refresh} = useSessionActivity(session, visible, 'delegated');
  const {snapshot} = current;
  const children = useMemo(() => snapshot && delegatedChildren(snapshot.agents), [snapshot]);
  async function stop(nodeId: number) {
    await window.omgui.sessionJobStop(snapshot!.sessionId, nodeId);
    refresh();
  }
  return {children, stop, error: current.error};
}

export function usePanelNavigationGuard() {
  const active = useRef(false);
  useLayoutEffect(() => {
    active.current = true;
    return () => { active.current = false; };
  }, []);
  return active;
}

type AgentPresenceCounts = Record<AgentPresence, number>;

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

interface OutputTailView {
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
