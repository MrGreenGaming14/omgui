import assert from 'node:assert/strict';
import {test} from 'node:test';
import {setImmediate} from 'node:timers/promises';
import {parseTimelineUpdate} from '../shared/sessionTimeline';
import type {ActivityRow, TimelineUpdate} from '../shared/api';
import {applyTimelineUpdate, createTimelineReader} from './useSessionTimeline';

const turn: ActivityRow = {id: '2', kind: 'turn', ancestors: [], label: 'Turn'};
const call: ActivityRow = {id: '9', kind: 'call', turn: '2', ancestors: ['2'], label: 'Read', status: 'running'};
const job: ActivityRow = {id: '10', kind: 'job', turn: '2', parent: '9', ancestors: ['9', '2'], label: 'Worker'};
const compaction: ActivityRow = {id: '12', kind: 'compaction', chat: '12', ancestors: [], label: 'Compaction', covers: ['2']};
const update: TimelineUpdate = {revision: '20', rows: [], removed: [], reset: false, harness: 'omp', live: true};

test('timeline changes share the remaining read interval and idle changes read immediately', async t => {
  t.mock.timers.enable({apis: ['setTimeout', 'Date'], now: 0});
  t.mock.method(performance, 'now', Date.now);
  const reads: number[] = [];
  const reader = createTimelineReader(async () => { reads.push(Date.now()); });
  reader.schedule();
  assert.deepEqual(reads, [0]);
  await setImmediate();
  t.mock.timers.tick(79);
  reader.schedule();
  reader.schedule();
  assert.deepEqual(reads, [0]);
  t.mock.timers.tick(1);
  assert.deepEqual(reads, [0, 80]);
  await setImmediate();
  t.mock.timers.tick(80);
  reader.schedule();
  assert.deepEqual(reads, [0, 80, 160]);
});

test('timeline reads serialize changes during slow requests and discard cancelled work', async t => {
  t.mock.timers.enable({apis: ['setTimeout', 'Date'], now: 100});
  t.mock.method(performance, 'now', Date.now);
  const reads: number[] = [];
  const reader = createTimelineReader(async () => { reads.push(Date.now()); });
  reader.readNow();
  t.mock.timers.tick(100);
  reader.schedule();
  reader.readNow();
  assert.deepEqual(reads, [100]);
  await setImmediate();
  assert.deepEqual(reads, [100, 200]);
  reader.schedule();
  reader.cancel();
  t.mock.timers.tick(100);
  assert.deepEqual(reads, [100, 200]);
  reader.readNow();
  reader.schedule();
  reader.cancel();
  await setImmediate();
  t.mock.timers.tick(100);
  assert.deepEqual(reads, [100, 200, 300]);
});

test('projection patches update one canonical row and do not duplicate replayed entries', () => {
  const original = [turn, call, job];
  const failed = {...call, status: 'error'};
  const patch = {...update, rows: [compaction, failed]};
  const changed = applyTimelineUpdate(original, patch);
  assert.deepEqual(changed, [turn, failed, job, compaction]);
  assert.deepEqual(patch.rows, [compaction, failed], 'applying a patch must not mutate the IPC data');
  assert.deepEqual(applyTimelineUpdate(changed, patch), changed);
  assert.equal(applyTimelineUpdate(changed, update), changed, 'text-only revisions do not republish the rows');
});

test('subtree removals and replacement snapshots discard stale rows', () => {
  assert.deepEqual(applyTimelineUpdate([turn, call, job, compaction], {...update, removed: ['9']}), [turn, compaction]);
  assert.deepEqual(applyTimelineUpdate([turn, call, job], {...update, reset: true, rows: [turn], live: false}), [turn]);
});

test('timeline IPC preserves large IDs and zero readings but rejects invalid row metrics', () => {
  const row = {...compaction, id: '18446744073709551615', context: {used: 0, window: 200, estimated: true}};
  assert.deepEqual(parseTimelineUpdate(JSON.stringify({...update, rows: [row]})).rows, [row]);
  for (const item of [{...row, chat: '0'}, {...row, context: {used: 0, window: 0}}, {...row, durationMs: -1}]) {
    assert.throws(() => parseTimelineUpdate(JSON.stringify({...update, rows: [item]})), TypeError);
  }
});
