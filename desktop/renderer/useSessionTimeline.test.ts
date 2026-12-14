import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseTimelineUpdate, type ActivityRow, type TimelineUpdate} from '../shared/sessionTimeline';
import {applyTimelineUpdate} from './useSessionTimeline';

const turn: ActivityRow = {id: '2', kind: 'turn', ancestors: [], label: 'Turn'};
const call: ActivityRow = {id: '9', kind: 'call', turn: '2', ancestors: ['2'], label: 'Read', status: 'running'};
const job: ActivityRow = {id: '10', kind: 'job', turn: '2', parent: '9', ancestors: ['9', '2'], label: 'Worker'};
const compaction: ActivityRow = {id: '12', kind: 'compaction', chat: '12', ancestors: [], label: 'Compaction', covers: ['2']};
const update: TimelineUpdate = {revision: '20', rows: [], removed: [], reset: false, harness: 'omp', live: true};

test('projection patches update one canonical row and do not duplicate replayed entries', () => {
  const older = {...compaction, id: '18446744073709551614'};
  const latest = {...compaction, id: '18446744073709551615', context: {used: 0, window: 200, estimated: true}};
  const original = [turn, call, job, older];
  const failed = {...call, status: 'error'};
  const patch = parseTimelineUpdate(JSON.stringify({...update, rows: [latest, failed]}));
  const changed = applyTimelineUpdate(original, patch);
  assert.deepEqual(changed, [turn, failed, job, older, latest]);
  assert.deepEqual(patch.rows, [latest, failed], 'applying a patch must not mutate the IPC data');
  assert.deepEqual(applyTimelineUpdate(changed, patch), changed);
  assert.equal(applyTimelineUpdate(changed, update), changed, 'text-only revisions do not republish the rows');
});

test('subtree removals and replacement snapshots discard stale rows', () => {
  assert.deepEqual(applyTimelineUpdate([turn, call, job, compaction], {...update, removed: ['9']}), [turn, compaction]);
  assert.deepEqual(applyTimelineUpdate([turn, call, job], {...update, reset: true, rows: [turn], live: false}), [turn]);
});

test('timeline IPC rejects invalid row IDs and metrics', () => {
  for (const fields of [{chat: '0'}, {context: {used: 0, window: 0}}, {durationMs: -1}]) {
    assert.throws(() => parseTimelineUpdate(JSON.stringify({...update, rows: [{...compaction, ...fields}]})),
      TypeError, JSON.stringify(fields));
  }
});
