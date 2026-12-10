import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { createSessionHistoryLoader, groupSessions, type HistoryState } from './history';
import type { SessionRow } from '../shared/api';

const row: SessionRow = {
  id: 'session-id',
  title: 'Example session',
  project: null,
  harness: null,
  node: 'local',
  waiting: false,
  bound: false,
  updated: 0,
};

test('saved pins appear exactly once and keep history order within each section', () => {
  const station = {...row, id: 'newer', title: 'Map the station routes'};
  const orchard = {...row, id: 'older', title: 'Plan the orchard pilot'};
  const project = {...row, id: 'project', project: 'Garden'};
  const rows = [station, orchard, project];
  const pins = new Set(['project', 'missing', 'older']);
  assert.deepEqual(groupSessions(rows, [], pins), {pinned: [orchard, project], projects: new Map(), recent: [station]});
  assert.deepEqual(groupSessions(rows, ['orchard'], pins), {pinned: [orchard], projects: new Map(), recent: []});
  pins.clear();
  assert.deepEqual(groupSessions(rows, [], pins), {pinned: [], projects: new Map([['Garden', [project]]]), recent: [station, orchard]});
});

test('an older response cannot replace the newest session history', async () => {
  let nextResponse = setImmediate<SessionRow[]>([]);
  const states: HistoryState[] = [];
  const loader = createSessionHistoryLoader(() => nextResponse, state => states.push(state));

  const older = loader.refresh();
  nextResponse = Promise.resolve([row]);
  await loader.refresh();
  await older;

  assert.deepEqual(states.at(-1), { status: 'ready', rows: [row] });
});

test('a failed history read can be retried to recover the session list', async () => {
  let fail = true;
  const states: HistoryState[] = [];
  const loader = createSessionHistoryLoader(async () => {
    if (fail) throw new Error('History unavailable');
    return [row];
  }, state => states.push(state));

  await loader.refresh();
  assert.deepEqual(states.splice(0), [{ status: 'loading' }, { status: 'error' }]);

  fail = false;
  const retry = loader.refresh();
  assert.deepEqual(states.at(-1), { status: 'loading' });
  await retry;
  assert.deepEqual(states.at(-1), { status: 'ready', rows: [row] });
});

test('a background read failure leaves the last usable session rows available', async () => {
  let fail = false;
  const states: HistoryState[] = [];
  const loader = createSessionHistoryLoader(async () => {
    if (fail) throw new Error('History unavailable');
    return [row];
  }, state => states.push(state));
  await loader.refresh();

  fail = true;
  const refresh = loader.refresh({background: true});
  assert.deepEqual(states.at(-1), { status: 'ready', rows: [row] });
  await refresh;
  assert.deepEqual(states.at(-1), { status: 'error', rows: [row] });
});
