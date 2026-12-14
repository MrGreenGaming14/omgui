import type {
  WorkloadGroup,
  WorkloadOwner,
  WorkloadPressure,
  WorkloadSnapshot,
  WorkloadUsage,
} from '../shared/processManager';

export type ProcessSortKey = 'cpu' | 'memory' | 'tasks' | 'group' | 'label';
export type SortDirection = 'asc' | 'desc';
export type OwnerFilter = 'all' | WorkloadOwner['kind'];
export type WorkloadTone = 'normal' | 'warn' | 'danger' | 'muted';

export interface WorkloadRow {
  group: WorkloadGroup;
  cpuPercent: number | null;
}

const BYTE_UNITS = ['B', 'KB', 'MB', 'GB'] as const;

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  let value = bytes;
  for (const unit of BYTE_UNITS) {
    if (value < 1024 || unit === 'GB') {
      return unit === 'B' ? `${Math.round(bytes)} B` : `${value.toFixed(1)} ${unit}`;
    }
    value /= 1024;
  }
  return `${Math.round(bytes)} B`;
}

export function computeCpuPercent(
  currentCpuUsec: number,
  previousCpuUsec: number,
  elapsedMs: number,
): number | null {
  if (
    !Number.isFinite(elapsedMs) ||
    elapsedMs <= 0 ||
    !Number.isFinite(currentCpuUsec) ||
    !Number.isFinite(previousCpuUsec) ||
    currentCpuUsec < previousCpuUsec
  ) {
    return null;
  }
  return (currentCpuUsec - previousCpuUsec) / (elapsedMs * 10);
}

export function formatCpuPercent(percent: number | null): string {
  if (percent === null || !Number.isFinite(percent)) return '—';
  return `${percent.toFixed(1)}%`;
}

export function groupCpuPercent(
  current: WorkloadSnapshot,
  previous: WorkloadSnapshot | null,
  groupId: string | null,
): number | null {
  if (
    !previous ||
    current.protection.kind !== 'active' ||
    previous.protection.kind !== 'active'
  ) {
    return null;
  }
  const elapsedMs = current.sampledMs - previous.sampledMs;
  if (groupId === null) {
    return computeCpuPercent(current.total.cpuUsec, previous.total.cpuUsec, elapsedMs);
  }
  const prior = previous.groups.find(group => group.id === groupId);
  const next = current.groups.find(group => group.id === groupId);
  if (!prior || !next) return null;
  return computeCpuPercent(next.usage.cpuUsec, prior.usage.cpuUsec, elapsedMs);
}

export function formatPressureSummary(pressure: WorkloadPressure, admission: WorkloadSnapshot['admission']): {
  label: string;
  tone: 'normal' | 'warn' | 'danger';
} {
  if (!pressure.available) {
    return {
      label: admission?.recovering
        ? 'Memory pressure unavailable · resuming queued background launches gradually'
        : 'Memory pressure unavailable',
      tone: 'warn',
    };
  }
  if (admission?.recovering && pressure.state !== 'hold') {
    return {label: 'Recovering · resuming queued background launches gradually', tone: 'warn'};
  }
  switch (pressure.state) {
    case 'normal':
      return {label: 'Normal · no memory-pressure delay', tone: 'normal'};
    case 'watch':
      return {label: 'Watch · no memory-pressure delay', tone: 'warn'};
    case 'hold':
      return pressure.enforce
        ? {label: 'Hold · queuing new background launches', tone: 'danger'}
        : {label: 'Hold (shadow mode) · memory pressure would defer launches', tone: 'warn'};
  }
}

export function formatAdmission(admission: WorkloadSnapshot['admission']): string {
  if (!admission) return 'Launch queue unavailable';
  const {delegates, launchReviews, jamAgents, jamPrograms, shadowWouldDefer} = admission;
  const queued = delegates + launchReviews + jamAgents + jamPrograms;
  return `Queued: ${queued} · Delegates ${delegates} · Launch reviews ${launchReviews} · Jam agents ${jamAgents} · Jam programs ${jamPrograms} · Shadow would have deferred: ${shadowWouldDefer}`;
}

export function formatLargestWorkload(sample: WorkloadSnapshot): string | null {
  if (sample.largestGroupId === null) return null;
  const group = sample.groups.find(group => group.id === sample.largestGroupId);
  if (!group) return null;
  const charge = group.usage.memory;
  // The parent and leaf cgroups are read separately, so a racing sample can exceed the total.
  const share = sample.total.memory > 0 && charge <= sample.total.memory
    ? ` (${(100 * charge / sample.total.memory).toFixed(1)}% of shared charge)`
    : '';
  return `Largest ${sample.total.memoryLimitHits === undefined ? 'cgroup charge' : 'private commit'}: ${group.label} · ${formatBytes(charge)}${share}`;
}

function reading(bytes: number | null, missing = '—'): string {
  return bytes === null ? missing : formatBytes(bytes);
}

export function formatCgroupPressure(pressure: WorkloadPressure) {
  const {memoryCurrentBytes, memoryHighBytes, swapCurrentBytes, swapMaxBytes,
    memoryHighEvents, memoryHighDelta, oomKillCount} = pressure;
  const delta = memoryHighDelta === null ? '—' : `+${memoryHighDelta}`;
  // The reader reports both a missing file and the kernel's "max" as null.
  const noLimit = 'unlimited or unavailable';
  return {
    memory: `memory.current ${reading(memoryCurrentBytes)} · Adaptive memory.high ${reading(memoryHighBytes, noLimit)}`,
    swap: `Swap current ${reading(swapCurrentBytes)} · Swap limit ${reading(swapMaxBytes, noLimit)}`,
    events: `memory.high events: ${memoryHighEvents ?? '—'} · Since last pressure sample: ${delta} · Kernel OOM kills: ${oomKillCount ?? '—'}`,
  };
}

const psiLabels = {omgui: 'omgui cgroup', current_cgroup: 'Current cgroup', host: 'Host'};
const pressureReasons = {
  sustained_memory_stalls: 'Sustained memory stalls',
  low_memory_headroom: 'Low memory headroom',
  sustained_memory_pressure: 'Sustained memory pressure',
  sustained_workload_reclaim: 'Sustained workload reclaim',
  oom_kill: 'Kernel OOM kill in the workload budget',
  recovered: 'Pressure subsided',
  scope_changed: 'Cgroup scope changed',
} satisfies Record<NonNullable<WorkloadPressure['lastReason']>, string>;

export function formatPressureDetails(pressure: WorkloadPressure, windows = false): string {
  const parts: string[] = [];
  if (pressure.hostHeadroomPct !== null) {
    parts.push(`Host headroom ${pressure.hostHeadroomPct.toFixed(1)}%`);
  }
  if (pressure.cgroupHeadroomPct !== null) {
    parts.push(`Cgroup headroom ${pressure.cgroupHeadroomPct.toFixed(1)}%`);
  }
  const some = pressure.memorySomeAvg10Pct === null ? '—' : `${pressure.memorySomeAvg10Pct.toFixed(2)}%`;
  const full = pressure.memoryFullAvg10Pct === null ? '—' : `${pressure.memoryFullAvg10Pct.toFixed(2)}%`;
  const scope = pressure.psiScope === null ? 'Memory' : psiLabels[pressure.psiScope];
  if (!windows) parts.push(`${scope} PSI avg10 · some ${some} · full ${full}`);
  if (pressure.lastReason !== null) parts.push(`Last transition: ${pressureReasons[pressure.lastReason]}`);
  return parts.join(' · ');
}

export function formatEventsSummary(usage: WorkloadUsage): string {
  if (usage.memoryLimitHits !== undefined) {
    return `Process limit hits: ${usage.taskLimitHits} · Memory limit hits: ${usage.memoryLimitHits}`;
  }
  return `Task limit hits: ${usage.taskLimitHits} · memory.high events: ${usage.memoryThrottles} · Kernel OOM kills: ${usage.oomKills}`;
}

export function ownerKindLabel(owner: WorkloadOwner): string {
  switch (owner.kind) {
    case 'session':
      return 'Session';
    case 'terminal':
      return 'Terminal';
    case 'job':
      return 'Job';
  }
}

export function groupStateTone(group: WorkloadGroup): WorkloadTone {
  if (group.usage.oomKills > 0) return 'danger';
  if (group.paused || group.state === 'waiting') return 'warn';
  if (group.state === 'working' || group.state === 'running') return 'normal';
  return 'muted';
}

export function filterWorkloadRows(
  rows: readonly WorkloadRow[],
  filter: OwnerFilter,
): WorkloadRow[] {
  if (filter === 'all') return [...rows];
  return rows.filter(row => row.group.owner.kind === filter);
}

function compareGroupIds(a: string, b: string): number {
  if (a === b) return 0;
  if (a.length !== b.length) return a.length < b.length ? -1 : 1;
  return a < b ? -1 : 1;
}

function compareNullableNumbers(a: number | null, b: number | null, desc: boolean): number {
  if (a === null && b === null) return 0;
  if (a === null) return 1;
  if (b === null) return -1;
  if (a === b) return 0;
  return desc ? b - a : a - b;
}

export function sortWorkloadRows(
  rows: readonly WorkloadRow[],
  sortBy: ProcessSortKey,
  direction: SortDirection,
): WorkloadRow[] {
  const desc = direction === 'desc';
  return [...rows].sort((a, b) => {
    let primary = 0;
    switch (sortBy) {
      case 'cpu':
        primary = compareNullableNumbers(a.cpuPercent, b.cpuPercent, desc);
        if (primary === 0) {
          primary = compareNullableNumbers(a.group.usage.memory, b.group.usage.memory, true);
        }
        break;
      case 'memory':
        primary = compareNullableNumbers(a.group.usage.memory, b.group.usage.memory, desc);
        if (primary === 0) {
          primary = compareNullableNumbers(a.cpuPercent, b.cpuPercent, true);
        }
        break;
      case 'tasks':
        primary = compareNullableNumbers(a.group.usage.tasks, b.group.usage.tasks, desc);
        if (primary === 0) {
          primary = compareNullableNumbers(a.group.usage.memory, b.group.usage.memory, true);
        }
        break;
      case 'group':
        primary = desc
          ? compareGroupIds(b.group.id, a.group.id)
          : compareGroupIds(a.group.id, b.group.id);
        break;
      case 'label': {
        const cmp = a.group.label.localeCompare(b.group.label, undefined, {sensitivity: 'base'});
        primary = desc ? -cmp : cmp;
        break;
      }
    }
    return primary !== 0 ? primary : compareGroupIds(a.group.id, b.group.id);
  });
}

export function defaultSortDirection(sortBy: ProcessSortKey): SortDirection {
  return sortBy === 'group' || sortBy === 'label' ? 'asc' : 'desc';
}
