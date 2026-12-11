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

export function formatPressureSummary(pressure: WorkloadPressure): {
  label: string;
  tone: 'normal' | 'warn' | 'danger';
} {
  if (!pressure.available) {
    return {label: 'Memory pressure unavailable · admitting launches', tone: 'warn'};
  }
  switch (pressure.state) {
    case 'normal':
      return {label: 'Normal · admitting launches', tone: 'normal'};
    case 'watch':
      return {label: 'Watch · admitting launches while memory is under pressure', tone: 'warn'};
    case 'hold':
      return pressure.enforce
        ? {label: 'Hold · queuing new background launches', tone: 'danger'}
        : {label: 'Hold (shadow mode) · launches would queue; still admitting', tone: 'warn'};
  }
}

export function formatPressureDetails(pressure: WorkloadPressure): string | null {
  const parts: string[] = [];
  if (pressure.hostHeadroomPct !== null) {
    parts.push(`Host headroom ${pressure.hostHeadroomPct.toFixed(1)}%`);
  }
  if (pressure.cgroupHeadroomPct !== null) {
    parts.push(`Cgroup headroom ${pressure.cgroupHeadroomPct.toFixed(1)}%`);
  }
  if (pressure.memorySomeAvg10Pct !== null || pressure.memoryFullAvg10Pct !== null) {
    const some = pressure.memorySomeAvg10Pct === null ? '—' : `${pressure.memorySomeAvg10Pct.toFixed(1)}%`;
    const full = pressure.memoryFullAvg10Pct === null ? '—' : `${pressure.memoryFullAvg10Pct.toFixed(1)}%`;
    parts.push(`PSI avg10 some/full ${some} / ${full}`);
  }
  return parts.length > 0 ? parts.join(' · ') : null;
}

export function formatEventsSummary(usage: WorkloadUsage): string {
  return `Task limit hits: ${usage.taskLimitHits} · Memory throttles: ${usage.memoryThrottles} · OOM kills: ${usage.oomKills}`;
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
