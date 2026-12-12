import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {WorkloadGroup, WorkloadPressure, WorkloadSnapshot} from '../shared/processManager';
import {
  computeCpuPercent,
  defaultSortDirection,
  filterWorkloadRows,
  formatBytes,
  formatCpuPercent,
  formatEventsSummary,
  formatPressureDetails,
  formatPressureSummary,
  groupCpuPercent,
  groupStateTone,
  ownerKindLabel,
  sortWorkloadRows,
  type WorkloadRow,
} from './processManagerModel';

function makeGroup(
  id: string,
  label: string,
  overrides: Partial<WorkloadGroup> = {},
): WorkloadGroup {
  return {
    id,
    owner: {kind: 'job', label},
    label,
    state: 'running',
    stateDetail: 'Running',
    paused: false,
    canInterrupt: false,
    canPause: false,
    canResume: false,
    canStop: true,
    usage: {
      tasks: 1,
      memory: 1024,
      resident: 512,
      cpuUsec: 100_000,
      taskLimitHits: 0,
      memoryThrottles: 0,
      oomKills: 0,
    },
    ...overrides,
  };
}

const basePressure: WorkloadPressure = {
  available: true,
  state: 'normal',
  enforce: false,
  sampleSeq: 1,
  sampledAtUnixMs: 1_700_000_000_000,
  hostHeadroomPct: 45.25,
  cgroupHeadroomPct: 72.5,
  memorySomeAvg10Pct: 1.25,
  memoryFullAvg10Pct: 0.0,
  lastReason: null,
};

test('formats bytes, CPU utilization, events, and pressure summaries', () => {
  assert.equal(formatBytes(0), '0 B');
  assert.equal(formatBytes(512), '512 B');
  assert.equal(formatBytes(1536), '1.5 KB');
  assert.equal(formatBytes(5 * 1024 ** 4), '5120.0 GB');

  assert.equal(computeCpuPercent(5_000_000, 2_000_000, 2_000), 150);
  assert.equal(computeCpuPercent(1, 2, 2_000), null);
  assert.equal(computeCpuPercent(10, 0, 0), null);
  assert.equal(formatCpuPercent(null), '—');
  assert.equal(formatCpuPercent(150), '150.0%');

  assert.equal(
    formatEventsSummary({
      tasks: 3,
      memory: 0,
      resident: 0,
      cpuUsec: 0,
      taskLimitHits: 2,
      memoryThrottles: 4,
      oomKills: 1,
    }),
    'Task limit hits: 2 · Memory throttles: 4 · OOM kills: 1',
  );

  assert.deepEqual(formatPressureSummary({...basePressure, available: false}), {
    label: 'Memory pressure unavailable · admitting launches',
    tone: 'warn',
  });
  assert.deepEqual(formatPressureSummary(basePressure), {
    label: 'Normal · admitting launches',
    tone: 'normal',
  });
  assert.deepEqual(formatPressureSummary({...basePressure, state: 'watch'}), {
    label: 'Watch · admitting launches while memory is under pressure',
    tone: 'warn',
  });
  assert.deepEqual(formatPressureSummary({...basePressure, state: 'hold', enforce: false}), {
    label: 'Hold (shadow mode) · launches would queue; still admitting',
    tone: 'warn',
  });
  assert.deepEqual(formatPressureSummary({...basePressure, state: 'hold', enforce: true}), {
    label: 'Hold · queuing new background launches',
    tone: 'danger',
  });
  assert.equal(
    formatPressureDetails(basePressure),
    'Host headroom 45.3% · Cgroup headroom 72.5% · PSI avg10 some/full 1.3% / 0.0%',
  );
});

test('computes total and per-group CPU percent across active snapshots', () => {
  const prev: WorkloadSnapshot = {
    sampledMs: 1_000,
    sampledAtUnixMs: 1_700_000_001_000,
    protection: {kind: 'active', limits: {tasks: 100, memoryHigh: 1000, memoryMax: 2000, cpuPercent: 400}},
    pressure: basePressure,
    total: {tasks: 2, memory: 2048, resident: 1024, cpuUsec: 1_000_000, taskLimitHits: 0, memoryThrottles: 0, oomKills: 0},
    groups: [makeGroup('5', 'Job: A', {usage: {tasks: 2, memory: 2048, resident: 1024, cpuUsec: 500_000, taskLimitHits: 0, memoryThrottles: 0, oomKills: 0}})],
  };
  const next: WorkloadSnapshot = {
    ...prev,
    sampledMs: 3_000,
    sampledAtUnixMs: 1_700_000_003_000,
    total: {...prev.total, cpuUsec: 3_000_000},
    groups: [makeGroup('5', 'Job: A', {usage: {...prev.groups[0].usage, cpuUsec: 1_500_000}})],
  };

  assert.equal(groupCpuPercent(next, prev, null), 100);
  assert.equal(groupCpuPercent(next, prev, '5'), 50);
  assert.equal(groupCpuPercent(next, prev, '99'), null);
  assert.equal(groupCpuPercent(next, null, '5'), null);
});

test('filters and deterministically sorts workload rows across keys and directions', () => {
  const session = makeGroup('10', 'Session: Alpha', {
    owner: {kind: 'session', sessionId: 's1', title: 'Alpha'},
    usage: {tasks: 2, memory: 2_000, resident: 1_000, cpuUsec: 0, taskLimitHits: 0, memoryThrottles: 0, oomKills: 0},
  });
  const terminal = makeGroup('2', 'Terminal 1: repo', {
    owner: {kind: 'terminal', terminalId: '1', label: 'repo'},
    paused: true,
    state: 'paused',
    usage: {tasks: 4, memory: 1_000, resident: 500, cpuUsec: 0, taskLimitHits: 0, memoryThrottles: 0, oomKills: 0},
  });
  const job = makeGroup('11', 'Job: beta', {
    owner: {kind: 'job', label: 'beta'},
    usage: {tasks: 1, memory: 4_000, resident: 3_000, cpuUsec: 0, taskLimitHits: 0, memoryThrottles: 0, oomKills: 1},
  });

  const rows: WorkloadRow[] = [
    {group: session, cpuPercent: 12.5},
    {group: terminal, cpuPercent: null},
    {group: job, cpuPercent: 40.0},
  ];

  assert.equal(ownerKindLabel(session.owner), 'Session');
  assert.equal(ownerKindLabel(terminal.owner), 'Terminal');
  assert.equal(ownerKindLabel(job.owner), 'Job');
  assert.equal(groupStateTone(job), 'danger');
  assert.equal(groupStateTone(terminal), 'warn');
  assert.equal(groupStateTone(session), 'normal');

  assert.deepEqual(
    filterWorkloadRows(rows, 'terminal').map(r => r.group.id),
    ['2'],
  );
  assert.deepEqual(
    sortWorkloadRows(rows, 'cpu', 'desc').map(r => r.group.id),
    ['11', '10', '2'],
  );
  assert.deepEqual(
    sortWorkloadRows(rows, 'cpu', 'asc').map(r => r.group.id),
    ['10', '11', '2'],
  );
  assert.deepEqual(
    sortWorkloadRows(rows, 'memory', 'desc').map(r => r.group.id),
    ['11', '10', '2'],
  );
  assert.deepEqual(
    sortWorkloadRows(rows, 'tasks', 'desc').map(r => r.group.id),
    ['2', '10', '11'],
  );
  assert.deepEqual(
    sortWorkloadRows(rows, 'group', 'asc').map(r => r.group.id),
    ['2', '10', '11'],
  );
  assert.deepEqual(
    sortWorkloadRows(rows, 'label', 'asc').map(r => r.group.id),
    ['11', '10', '2'],
  );
  assert.equal(defaultSortDirection('cpu'), 'desc');
  assert.equal(defaultSortDirection('group'), 'asc');
  assert.equal(defaultSortDirection('label'), 'asc');
});
