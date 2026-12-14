import assert from 'node:assert/strict';
import {test} from 'node:test';
import {
  parseRustSharingStatus,
  parseWorkloadGroupId,
  parseWorkloadSnapshot,
  parseWorkloadStopTicket,
  processManagerRequests,
} from './processManager';

const validTicket = '0123456789abcdef0123456789abcdef';

const baseUsage = {
  tasks: 2,
  memory: 4096,
  resident: 2048,
  cpuUsec: 150_000,
  taskLimitHits: 0,
  memoryThrottles: 1,
  oomKills: 0,
};

const baseSnapshot = {
  sampledMs: 1_200,
  sampledAtUnixMs: 1_700_000_000_000,
  protection: {
    kind: 'active',
    limits: {tasks: 8192, memoryHigh: 100_000, memoryMax: 200_000, cpuPercent: 400},
  },
  pressure: {
    available: true,
    state: 'watch',
    enforce: false,
    sampleSeq: 4,
    sampledAtUnixMs: 1_700_000_000_000,
    hostHeadroomPct: 24.5,
    cgroupHeadroomPct: 50.0,
    psiScope: 'omgui',
    memorySomeAvg10Pct: 5.5,
    memoryFullAvg10Pct: 0.25,
    memoryCurrentBytes: 101_000,
    memoryHighBytes: 100_000,
    swapCurrentBytes: 1999,
    swapMaxBytes: 2000,
    memoryHighEvents: 2312276,
    memoryHighDelta: 80,
    oomKillCount: 0,
    lastReason: 'sustained_memory_stalls',
  },
  admission: {delegates: 2, launchReviews: 1, jamAgents: 3, jamPrograms: 4, recovering: false, shadowWouldDefer: 0},
  largestGroupId: '12',
  total: baseUsage,
  groups: [
    {
      id: '12',
      owner: {kind: 'session', sessionId: 'omgui-1', title: 'Fix bug'},
      label: 'Session: Fix bug (omgui-1)',
      state: 'working',
      stateDetail: 'cargo test…',
      paused: false,
      canInterrupt: true,
      canPause: false,
      canResume: false,
      canStop: true,
      usage: baseUsage,
    },
  ],
};

test('validates workload group IDs, stop tickets, and IPC request arity', () => {
  assert.equal(parseWorkloadGroupId('1'), '1');
  assert.equal(parseWorkloadGroupId('18446744073709551615'), '18446744073709551615');
  for (const bad of [null, 1, '', '0', '01', '-1', '1\n', '1a', '18446744073709551616', '../1']) {
    assert.throws(() => parseWorkloadGroupId(bad), /Invalid workload group ID/);
  }

  for (const [request, args] of [
    [processManagerRequests.processManagerInterrupt, ['0']],
    [processManagerRequests.processManagerPause, ['0']],
    [processManagerRequests.processManagerResume, ['0']],
    [processManagerRequests.processManagerRequestStop, ['0']],
    [processManagerRequests.processManagerConfirmStop, ['0', validTicket]],
  ] as const) {
    assert.throws(() => request.parse(args), /Invalid workload group ID/, request.channel);
  }

  for (const bad of [null, '', 'short', '0123456789ABCDEF0123456789ABCDEF', 'g'.repeat(32)]) {
    assert.throws(() => processManagerRequests.processManagerConfirmStop.parse(['12', bad]), /Invalid workload stop confirmation/);
  }

  assert.throws(() => processManagerRequests.processManagerSnapshot.parse(['/tmp/other']), /expects 0 arguments/);
  assert.throws(() => processManagerRequests.processManagerInterrupt.parse(['12', '/tmp/other']), /expects 1 arguments/);
  assert.throws(() => processManagerRequests.processManagerConfirmStop.parse(['12']), /expects 2 arguments/);
  assert.throws(() => processManagerRequests.processManagerConfirmStop.parse(['12', validTicket, 'extra']), /expects 2 arguments/);
  assert.deepEqual(
    parseWorkloadStopTicket(JSON.stringify({ticket: validTicket, groupId: '9', label: 'Job: build', extra: 1})),
    {ticket: validTicket, groupId: '9', label: 'Job: build'},
  );
  assert.throws(() => parseWorkloadStopTicket(JSON.stringify({ticket: 'bad', groupId: '9', label: 'Job'})), /confirmation/);
  assert.throws(() => parseWorkloadStopTicket(JSON.stringify({ticket: validTicket, groupId: '0', label: 'Job'})), /group ID/);
});

test('Rust sharing revocation takes only a bounded workspace index', () => {
  const {processManagerRustRevoke} = processManagerRequests;
  assert.deepEqual(processManagerRustRevoke.parse([0]), [0]);
  assert.deepEqual(processManagerRustRevoke.parse([255]), [255]);
  for (const bad of [-1, 0.5, '/project', null, [], 256]) {
    assert.throws(() => processManagerRustRevoke.parse([bad]), /workspace index/);
  }
});

test('Rust status retains route diagnostics and configured paths but not native-only fields', () => {
  const status = {state: 'active', reason: 'Connected', servers: 1, consumers: 2,
    executable: '/toolchain/rust-analyzer', workspaces: ['/checkout', '/sibling']};
  for (const state of ['off', 'ready', 'active', 'unavailable']) {
    const source = {...status, state, environmentOverride: true, token: 'secret'};
    assert.deepEqual(parseRustSharingStatus(JSON.stringify(source), false), {...status, state, environmentOverride: false});
  }
  for (const [invalid, error] of [
    [{state: 'enabled'}, /Rust sharing status/], [{reason: 1}, /Rust sharing reason/],
    [{servers: -1}, /Rust sharing status/], [{consumers: 0.5}, /Rust sharing status/],
    [{workspaces: [true]}, /trusted workspace/], [{executable: {}}, /Rust analyzer path/],
    [{workspaces: ['x'.repeat(4097)]}, /trusted workspace/],
  ] as const) {
    assert.throws(() => parseRustSharingStatus(JSON.stringify({...status, ...invalid}), false), error);
  }
});

test('supports absent memory history and preserves only consistent, non-identifying peak samples after exit', () => {
  const record = {groupId: '9', sampledAtUnixMs: 1_700_000_000_000, exited: true,
    peakBytes: 100, analyzerBytes: 60, compilerBytes: 30, agentBytes: 10, otherBytes: 0};
  const parse = (recentMemory?: unknown) => parseWorkloadSnapshot(JSON.stringify({...baseSnapshot, recentMemory}));
  assert.equal(parse().recentMemory, undefined);
  assert.deepEqual(parse([{...record, args: ['private'], pid: 42}]).recentMemory, [record]);
  for (const invalid of [null, {}, [null], [{...record, groupId: '0'}], [{...record, sampledAtUnixMs: 1e20}],
    [{...record, exited: 1}], [{...record, analyzerBytes: -1}], [{...record, peakBytes: 90}],
    [{...record, otherBytes: '0'}], Array(33).fill(record)]) {
    assert.throws(() => parse(invalid));
  }
});

test('parses workload snapshots and strips unexpected fields', () => {
  const withExtras = {
    ...baseSnapshot,
    secretPath: '/proc/1/environ',
    pressure: {...baseSnapshot.pressure, raw: 'ignore'},
    admission: {...baseSnapshot.admission, raw: 'ignore'},
    groups: [
      {
        ...baseSnapshot.groups[0],
        pidList: [1234],
        owner: {...baseSnapshot.groups[0].owner, secret: true},
        usage: {...baseUsage, extra: 99},
      },
      {
        id: '13',
        owner: {kind: 'terminal', terminalId: '3', label: 'repo'},
        label: 'Terminal 3: repo',
        state: 'paused',
        stateDetail: 'Paused',
        paused: true,
        canInterrupt: false,
        canPause: false,
        canResume: true,
        canStop: true,
        usage: baseUsage,
      },
    ],
  };

  const parsed = parseWorkloadSnapshot(JSON.stringify(withExtras));
  assert.equal(parsed.groups.length, 2);
  assert.equal('secretPath' in parsed, false);
  assert.equal('raw' in parsed.pressure, false);
  assert.deepEqual(parsed.admission, baseSnapshot.admission);
  assert.equal(parsed.largestGroupId, '12');
  assert.equal('pidList' in parsed.groups[0], false);
  assert.equal('secret' in parsed.groups[0].owner, false);
  assert.equal('extra' in parsed.groups[0].usage, false);
  assert.equal(parsed.groups[1].owner.kind, 'terminal');
  assert.equal(parsed.groups[1].paused, true);

  const unavailable = parseWorkloadSnapshot(
    JSON.stringify({
      ...baseSnapshot,
      protection: {kind: 'unavailable', reason: 'Windows host'},
      pressure: {
        available: false,
        state: 'normal',
        enforce: false,
        sampleSeq: 0,
        sampledAtUnixMs: null,
        hostHeadroomPct: null,
        cgroupHeadroomPct: null,
        psiScope: null,
        memorySomeAvg10Pct: null,
        memoryFullAvg10Pct: null,
        memoryCurrentBytes: null,
        memoryHighBytes: null,
        swapCurrentBytes: null,
        swapMaxBytes: null,
        memoryHighEvents: null,
        memoryHighDelta: null,
        oomKillCount: null,
        lastReason: null,
      },
      admission: null,
      largestGroupId: null,
      groups: [],
    }),
  );
  assert.equal(unavailable.protection.kind, 'unavailable');
  assert.equal(unavailable.pressure.available, false);
  assert.equal(unavailable.pressure.memoryHighEvents, null);
  assert.equal(unavailable.pressure.memoryHighDelta, null);
  assert.equal(unavailable.pressure.oomKillCount, null);
  assert.equal(unavailable.admission, null);
  assert.equal(unavailable.largestGroupId, null);
});

test('preserves reclaim counters independently of kernel OOM events', () => {
  const pressure = {...baseSnapshot.pressure, state: 'hold', lastReason: 'sustained_workload_reclaim'};
  const parsed = parseWorkloadSnapshot(JSON.stringify({...baseSnapshot, pressure}));
  assert.deepEqual(parsed.pressure, pressure);

  // The first sample can report a real zero count without a prior sample for a delta.
  const firstSample = parseWorkloadSnapshot(JSON.stringify({
    ...baseSnapshot,
    pressure: {...baseSnapshot.pressure, state: 'normal', sampleSeq: 1, lastReason: null,
      memoryHighEvents: 0, memoryHighDelta: null, swapCurrentBytes: 0, swapMaxBytes: 0},
  })).pressure;
  assert.equal(firstSample.memoryHighEvents, 0);
  assert.equal(firstSample.memoryHighDelta, null);
  assert.equal(firstSample.swapCurrentBytes, 0);
  assert.equal(firstSample.swapMaxBytes, 0);
});

test('workload snapshots reject malformed counters, enums, owners and largest group references', () => {
  const [group] = baseSnapshot.groups;
  const {pressure, protection, admission} = baseSnapshot;
  const parse = (change: object) => parseWorkloadSnapshot(JSON.stringify({...baseSnapshot, ...change}));
  for (const input of [null, []]) {
    assert.throws(() => parseWorkloadSnapshot(JSON.stringify(input)), /Invalid workload snapshot/);
  }
  for (const [change, error] of [
    [{sampledMs: -1}, /Invalid workload snapshot/], [{sampledAtUnixMs: 1.5}, /Invalid workload snapshot/],
    [{protection: {kind: 'unknown'}}, /Invalid workload protection kind/],
    [{protection: {...protection, limits: {...protection.limits, tasks: -1}}}, /Invalid workload limits/],
    [{admission: {...admission, delegates: 0.5}}, /Invalid launch admission/],
    [{admission: {...admission, recovering: 1}}, /Invalid launch admission/],
    [{total: {...baseUsage, oomKills: -1}}, /Invalid workload total usage/],
    [{largestGroupId: '13'}, /Invalid largest active workload/],
    [{groups: Array(257).fill(group)}, /Invalid workload snapshot/],
  ] as const) {
    assert.throws(() => parse(change), error);
  }
  for (const change of [{state: 'panic'}, {hostHeadroomPct: 101}, {lastReason: 'other'}, {memoryHighDelta: -1},
    {psiScope: 'other'}, {swapMaxBytes: 'max'}, {memoryFullAvg10Pct: -0.5}]) {
    assert.throws(() => parse({pressure: {...pressure, ...change}}), /Invalid workload pressure/);
  }
  for (const [change, error] of [
    [{usage: {...baseUsage, tasks: 0}}, /Invalid largest active workload/], [{id: '0'}, /Invalid workload group ID/],
    [{state: 'killed'}, /Invalid workload group at index 0/], [{canStop: 'yes'}, /Invalid workload group at index 0/],
    [{owner: {kind: 'pid', pid: 42}}, /Invalid workload owner kind/],
    [{stateDetail: '\uD800'}, /Invalid workload group state detail/], [{label: 'x'.repeat(4097)}, /Invalid workload group label/],
  ] as const) {
    assert.throws(() => parse({groups: [{...group, ...change}]}), error);
  }
});

test('Windows job limit notifications survive projection without becoming OOM kills', () => {
  const total = {...baseUsage, memoryLimitHits: 4};
  const usage = {...baseUsage, memoryLimitHits: 2};
  const sample = {...baseSnapshot, total, groups: [{...baseSnapshot.groups[0], usage}]};
  const result = parseWorkloadSnapshot(JSON.stringify(sample));
  assert.deepEqual([result.total, result.groups[0].usage], [total, usage]);
  assert.throws(() => parseWorkloadSnapshot(JSON.stringify({...sample, total: {...total, memoryLimitHits: -1}})),
    /Invalid workload total usage\.memoryLimitHits/);
});
