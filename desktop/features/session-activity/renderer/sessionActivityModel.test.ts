import assert from 'node:assert/strict';
import {test} from 'node:test';
import {setImmediate} from 'node:timers/promises';
import type {AgentItem, BackgroundJobItem, BtwRecord, SessionTreeRow} from '../shared/sessionActivity';
import {
  activityRefresh,
  agentCountsByPresence,
  btwUnavailableMessage,
  canAskBtw,
  chooseInitialAgentPresence,
  createActivityRead,
  delegatedChildren,
  localActivitySession,
  filterAgentsByPresence,
  formatDurationMs,
  formatTimelineDuration,
  harnessStatusPresentation,
  isBtwBusy,
  runningJobCount,
  tailLines,
  toggleSessionCollapsed,
  upsertBtwRecord,
  visibleTreeRows,
} from './sessionActivityModel';

function makeAgent(nodeId: number, presence: AgentItem['presence'], overrides: Partial<AgentItem> = {}): AgentItem {
  return {
    nodeId,
    presence,
    title: `agent-${nodeId}`,
    statusLabel: presence === 'live' ? 'Running' : presence === 'idle' ? 'Done' : 'Stopped',
    tone: presence === 'live' ? 'accent' : 'muted',
    running: presence === 'live',
    pending: false,
    waitingForInput: false,
    waitingOn: false,
    detached: false,
    output: '',
    canOpen: false,
    canOpenSession: false,
    hasTranscript: false,
    canDetach: false,
    canStop: presence === 'live',
    ...overrides,
  };
}

test('peer chats have no local activity target and only delegated children appear in node order', () => {
  assert.equal(localActivitySession('peer:remote:chat'), null);
  assert.equal(localActivitySession('local-chat'), 'local-chat');
  const agents = [
    makeAgent(4, 'live', {childSessionId: 'four', delegatedAccess: 'read'}),
    makeAgent(1, 'idle', {childSessionId: 'one'}),
    makeAgent(3, 'asleep', {childSessionId: 'three', delegatedAccess: 'write'}),
    makeAgent(2, 'live', {delegatedAccess: 'read'}),
  ];
  assert.deepEqual(delegatedChildren(agents).map(child => child.childSessionId), ['three', 'four']);
});

test('only the agents panel follows child changes and polls for live delegated presence', () => {
  const agents = [makeAgent(1, 'live', {childSessionId: 'child', delegatedAccess: 'read'})];
  const snapshot = {sessionId: 'parent', nowMs: 0, agents, jobs: [], waitBlocked: false};
  const {scope, poll} = activityRefresh.agents;
  assert.equal(scope(snapshot, ['child'], []), true);
  assert.equal(scope(snapshot, ['other'], []), false);
  assert.ok(poll(snapshot));
  for (const refresh of [activityRefresh.delegated, activityRefresh.jobs]) {
    assert.equal(refresh.scope, 'selected');
    assert.equal(refresh.poll, undefined);
  }
});

test('panels share in-flight reads until invalidation and stale responses cannot evict the new read', async () => {
  let reads = 0;
  const read = createActivityRead(async sessionId => {
    const nowMs = ++reads;
    if (nowMs === 2) await setImmediate();
    return {sessionId, nowMs, agents: [], jobs: [], waitBlocked: false};
  });
  const first = read('a');
  const shared = read('a');
  read.invalidate('a');
  const next = read('a');
  await first;
  const results = await Promise.all([first, shared, next, read('a'), read('b')]);
  assert.deepEqual(results.map(snapshot => snapshot.nowMs), [1, 1, 2, 2, 3]);
  assert.equal((await read('a')).nowMs, 4);
});

test('a failed activity read does not prevent retrying the same chat', async () => {
  let offline = true;
  const read = createActivityRead(async sessionId => {
    if (offline) throw new Error('offline');
    return {sessionId, nowMs: 0, agents: [], jobs: [], waitBlocked: false};
  });
  await assert.rejects(read('a'), /offline/);
  offline = false;
  assert.equal((await read('a')).sessionId, 'a');
});

test('agent presence grouping and initial tab selection follow live -> idle -> asleep', () => {
  const agents = [
    makeAgent(1, 'live'),
    makeAgent(2, 'live'),
    makeAgent(3, 'idle'),
    makeAgent(4, 'asleep'),
  ];
  assert.deepEqual(agentCountsByPresence(agents), {live: 2, idle: 1, asleep: 1});
  assert.deepEqual(filterAgentsByPresence(agents, 'idle').map(a => a.nodeId), [3]);
  assert.equal(chooseInitialAgentPresence(agents), 'live');
  assert.equal(chooseInitialAgentPresence([makeAgent(3, 'idle'), makeAgent(4, 'asleep')]), 'idle');
  assert.equal(chooseInitialAgentPresence([makeAgent(4, 'asleep')]), 'asleep');
  assert.equal(chooseInitialAgentPresence([]), 'live');
});

test('timeline comparisons preserve sub-minute differences across the seconds boundary', () => {
  assert.equal(formatTimelineDuration(975), '975ms');
  assert.equal(formatTimelineDuration(2914), `${new Intl.NumberFormat().format(2.91)}s`);
  assert.equal(formatTimelineDuration(60_000), '1m');
});

test('tailLines truncates to the requested tail lines and formatDurationMs formats concisely', () => {
  const fourLines = 'one\ntwo\nthree\nfour';
  assert.deepEqual(tailLines(fourLines, 10), {
    shown: fourLines,
    totalLines: 4,
    truncated: false,
  });
  assert.deepEqual(tailLines(fourLines, 2), {
    shown: 'three\nfour',
    totalLines: 4,
    truncated: true,
  });
  assert.equal(formatDurationMs(450), '450ms');
  assert.equal(formatDurationMs(14_200), '14s');
  assert.equal(formatDurationMs(125_000), '2m 5s');
  assert.equal(formatDurationMs(3_900_000), '1h 05m');
});

test('runningJobCount counts only running background jobs', () => {
  const jobs: BackgroundJobItem[] = [
    {
      nodeId: 1, title: 'watch', statusLabel: 'Running', tone: 'accent', running: true,
      detached: false, waitingOn: false, canStop: true, output: '',
    },
    {
      nodeId: 2, title: 'build', statusLabel: 'Done', tone: 'ok', running: false,
      exitCode: 0, detached: false, waitingOn: false, canStop: false, output: '',
    },
  ];
  assert.equal(runningJobCount(jobs), 1);
});

test('visibleTreeRows collapses entire session subtrees including fork points and child sessions', () => {
  const rows: SessionTreeRow[] = [
    {
      rowId: 'session:root', kind: 'session', depth: 0, sessionId: 'root', label: 'Root',
      delegated: false, isCurrent: false, onPath: true, hasChildren: true,
    },
    {
      rowId: 'session:child', kind: 'session', depth: 1, sessionId: 'child', label: 'Delegated child',
      delegated: true, isCurrent: false, onPath: true, hasChildren: true,
    },
    {
      rowId: 'fork:child:1', kind: 'forkPoint', depth: 2, sessionId: 'child', label: 'Fork at turn 1',
      delegated: false, isCurrent: false, onPath: false, hasChildren: true,
    },
    {
      rowId: 'session:grandchild', kind: 'session', depth: 3, sessionId: 'grandchild', label: 'Fork branch',
      delegated: false, isCurrent: false, onPath: false, hasChildren: false,
    },
    {
      rowId: 'session:sibling', kind: 'session', depth: 0, sessionId: 'sibling', label: 'Sibling root',
      delegated: false, isCurrent: true, onPath: true, hasChildren: false,
    },
  ];

  let collapsed = toggleSessionCollapsed(new Set(), 'child');
  assert.deepEqual(
    visibleTreeRows(rows, collapsed).map(row => row.rowId),
    ['session:root', 'session:child', 'session:sibling'],
  );

  collapsed = toggleSessionCollapsed(collapsed, 'child');
  assert.equal(visibleTreeRows(rows, collapsed).length, 5);
});

test('btw state helpers detect busy records, unavailability copy, and record upserts', () => {
  const doneRecord: BtwRecord = {
    id: 'r1',
    question: 'Q1',
    answer: 'A1',
    status: 'done',
    error: null,
    followUps: [{question: 'Q2', answer: '', status: 'running', error: null}],
    updatedAt: 10,
  };
  assert.equal(isBtwBusy({running: false, records: [doneRecord]}), true);
  assert.equal(canAskBtw({available: true, bound: false}, 'hi'), false);
  assert.equal(canAskBtw({available: true, bound: true}, '   '), false);
  assert.equal(canAskBtw({available: true, bound: true}, 'hi'), true);
  assert.equal(btwUnavailableMessage({available: false, bound: false, reason: null}), 'Side questions need an omp session');
  assert.equal(btwUnavailableMessage({available: true, bound: false, reason: null}), 'Send a message first to start this session');

  const updated = upsertBtwRecord([doneRecord], {...doneRecord, status: 'done', followUps: []});
  assert.equal(updated.length, 1);
  assert.equal(updated[0]?.followUps.length, 0);

  const prepended = upsertBtwRecord(updated, {...doneRecord, id: 'r2'});
  assert.deepEqual(prepended.map(r => r.id), ['r2', 'r1']);
});

