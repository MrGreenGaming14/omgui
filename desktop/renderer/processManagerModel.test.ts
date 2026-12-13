import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {WorkloadGroup, WorkloadPressure, WorkloadSnapshot} from '../shared/processManager';
import {
  computeCpuPercent,
  defaultSortDirection,
  filterWorkloadRows,
  formatAdmission,
  formatBytes,
  formatCgroupPressure,
  formatCpuPercent,
  formatEventsSummary,
  formatLargestWorkload,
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
  psiScope: 'omgui',
  memorySomeAvg10Pct: 1.25,
  memoryFullAvg10Pct: 0.0,
  memoryCurrentBytes: 1024,
  memoryHighBytes: 1024,
  swapCurrentBytes: 0,
  swapMaxBytes: 0,
  memoryHighEvents: 300,
  memoryHighDelta: 0,
  oomKillCount: 0,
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
    'Task limit hits: 2 · memory.high events: 4 · Kernel OOM kills: 1',
  );

  assert.deepEqual(formatPressureSummary({...basePressure, available: false}, null), {
    label: 'Memory pressure unavailable',
    tone: 'warn',
  });
  assert.deepEqual(formatPressureSummary(basePressure, null), {
    label: 'Normal · no memory-pressure delay',
    tone: 'normal',
  });
  assert.deepEqual(formatPressureSummary({...basePressure, state: 'watch'}, null), {
    label: 'Watch · no memory-pressure delay',
    tone: 'warn',
  });
  assert.deepEqual(formatPressureSummary({...basePressure, state: 'hold', enforce: false}, null), {
    label: 'Hold (shadow mode) · memory pressure would defer launches',
    tone: 'warn',
  });
  assert.deepEqual(formatPressureSummary({...basePressure, state: 'hold', enforce: true}, null), {
    label: 'Hold · queuing new background launches',
    tone: 'danger',
  });
  assert.equal(
    formatPressureDetails(basePressure),
    'Host headroom 45.3% · Cgroup headroom 72.5% · omgui cgroup PSI avg10 · some 1.25% · full 0.00%',
  );
});

test('distinguishes real zeroes from missing counters and unbounded or unreadable limits', () => {
  assert.deepEqual(formatCgroupPressure({...basePressure, memoryHighEvents: 0}), {
    memory: 'memory.current 1.0 KB · Adaptive memory.high 1.0 KB',
    swap: 'Swap current 0 B · Swap limit 0 B',
    events: 'memory.high events: 0 · Since last pressure sample: +0 · Kernel OOM kills: 0',
  });
  assert.deepEqual(formatCgroupPressure({
    ...basePressure, memoryCurrentBytes: 0, memoryHighBytes: null, swapCurrentBytes: null,
    swapMaxBytes: null, memoryHighEvents: null, memoryHighDelta: null, oomKillCount: null,
  }), {
    memory: 'memory.current 0 B · Adaptive memory.high unlimited or unavailable',
    swap: 'Swap current — · Swap limit unlimited or unavailable',
    events: 'memory.high events: — · Since last pressure sample: — · Kernel OOM kills: —',
  });
  assert.match(formatPressureDetails({...basePressure, psiScope: 'host', memorySomeAvg10Pct: null}),
    /Host PSI avg10 · some — · full 0\.00%/);
  assert.match(formatPressureDetails({...basePressure, psiScope: 'current_cgroup'}), /Current cgroup PSI avg10/);
  assert.match(formatPressureDetails({
    ...basePressure, psiScope: null, memorySomeAvg10Pct: null, memoryFullAvg10Pct: null,
  }), /Memory PSI avg10 · some — · full —/);
  assert.match(formatPressureDetails({...basePressure, state: 'hold', lastReason: 'sustained_workload_reclaim'}),
    /Last transition: Sustained workload reclaim$/);
});

test('reports actual queues separately from cumulative shadow decisions, with hold preceding recovery', () => {
  const admission = {delegates: 2, launchReviews: 1, jamAgents: 3, jamPrograms: 4, recovering: true, shadowWouldDefer: 5};
  assert.equal(formatAdmission(null), 'Launch queue unavailable');
  assert.equal(formatAdmission(admission),
    'Queued: 10 · Delegates 2 · Launch reviews 1 · Jam agents 3 · Jam programs 4 · Shadow would have deferred: 5');
  assert.match(formatPressureSummary({...basePressure, enforce: true, state: 'hold'}, admission).label, /^Hold/);
  assert.match(formatPressureSummary({...basePressure, enforce: true, state: 'watch'}, admission).label, /^Recovering/);
  assert.equal(formatPressureSummary({...basePressure, available: false, enforce: true}, admission).label,
    'Memory pressure unavailable · resuming queued background launches gradually');
});

test('uses the active cgroup charge leader, not RSS or an exited group, and only shows a credible share', () => {
  const leader = makeGroup('2', 'Build');
  const sample: WorkloadSnapshot = {
    sampledMs: 1000, sampledAtUnixMs: 1000, pressure: basePressure, admission: null,
    protection: {kind: 'active', limits: {tasks: 100, memoryHigh: 1800, memoryMax: 2000, cpuPercent: 400}},
    largestGroupId: leader.id, total: {...leader.usage, memory: 1600},
    groups: [
      makeGroup('1', 'Review', {usage: {...leader.usage, memory: 576, resident: 576}}),
      makeGroup('3', 'Finished', {state: 'exited', stateDetail: 'Exited', usage: {...leader.usage, tasks: 0, memory: 5000}}),
      leader,
    ],
  };
  assert.equal(formatLargestWorkload(sample), 'Largest cgroup charge: Build · 1.0 KB (64.0% of shared charge)');
  assert.equal(formatLargestWorkload({...sample, largestGroupId: null}), null);
  for (const memory of [0, 512]) {
    assert.equal(formatLargestWorkload({...sample, total: {...sample.total, memory}}), 'Largest cgroup charge: Build · 1.0 KB');
  }
});

test('computes total and per-group CPU percent across active snapshots', () => {
  const prev: WorkloadSnapshot = {
    sampledMs: 1_000,
    sampledAtUnixMs: 1_700_000_001_000,
    protection: {kind: 'active', limits: {tasks: 100, memoryHigh: 1000, memoryMax: 2000, cpuPercent: 400}},
    pressure: basePressure,
    admission: null,
    largestGroupId: '5',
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

test('Windows pressure and job notifications do not claim Linux stall or OOM evidence', () => {
  const pressure = {...basePressure, hostHeadroomPct: 15, cgroupHeadroomPct: null, lastReason: null};
  assert.equal(formatPressureDetails(pressure, true), 'Host headroom 15.0%');
  const usage = {...makeGroup('1', 'Build').usage, taskLimitHits: 2, memoryLimitHits: 3};
  assert.equal(formatEventsSummary(usage), 'Process limit hits: 2 · Memory limit hits: 3');
});
