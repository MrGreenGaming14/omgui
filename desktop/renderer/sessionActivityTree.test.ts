import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ActivityRow} from '../shared/sessionTimeline';
import {activityWindow, buildActivityTree, moveActivityFocus, relocateActivityAnchor} from './sessionActivityTree';

function row(id: number, kind: ActivityRow['kind'], fields: Partial<ActivityRow> = {}): ActivityRow {
  return {id: String(id), kind, label: `${kind} ${id}`, ancestors: [], ...fields};
}

test('only recorded links group and nest activity; compaction stays at its boundary', () => {
  const tree = buildActivityTree([
    row(2, 'turn'),
    row(3, 'call', {turn: '2', parent: '5'}),
    row(4, 'call'),
    row(5, 'job', {turn: '2'}),
    row(6, 'decision', {turn: '2', parent: '3'}),
    row(7, 'compaction', {covers: ['2']}),
    row(8, 'call', {turn: '2', parent: '99'}),
    row(9, 'turn'),
    row(10, 'call', {turn: '9', parent: '3'}),
  ]);
  assert.deepEqual(tree.entries.map(entry => [entry.row.id, entry.depth]), [
    ['2', 1], ['5', 2], ['3', 3], ['6', 4], ['8', 2], ['4', 1], ['7', 1], ['9', 1], ['10', 2],
  ]);
  assert.equal(tree.byId.get('6')?.parent?.row.id, '3');
  assert.equal(tree.byId.get('10')?.parent?.row.id, '9', 'a link cannot move a record to a different turn');
  assert.equal(moveActivityFocus(tree, tree.entries[1], 'ArrowRight')?.row.id, '3');
  assert.equal(moveActivityFocus(tree, tree.entries[1], 'ArrowLeft')?.row.id, '2');
});

test('context uses the latest complete pair in recording order without filling missing values', () => {
  const rows = [
    row(1, 'turn', {context: {used: 1}}),
    row(2, 'model', {turn: '1', context: {window: 2_000}}),
  ];
  const partial = buildActivityTree(rows);
  assert.equal(partial.hasContext, true);
  assert.equal(partial.context, undefined);

  const complete = buildActivityTree([...rows,
    row(3, 'compaction', {context: {used: 50, window: 1_000}}),
    row(4, 'model', {turn: '1', context: {used: 0, window: 500, estimated: true}}),
    row(5, 'model', {turn: '1', context: {used: 200}}),
  ]);
  assert.equal(complete.context?.id, '4');
  assert.deepEqual(complete.context?.context, {used: 0, window: 500, estimated: true});
});

test('a common ruler preserves overlap and recorded starts without extending open or untimed work', () => {
  const rows = [
    row(1, 'turn', {started: 0, status: 'running'}),
    row(2, 'call', {turn: '1', started: 10, ended: 40}),
    row(3, 'job', {turn: '1', started: 20, ended: 30, status: 'error'}),
    row(4, 'call', {durationMs: 500}),
    row(5, 'job', {started: 50, status: 'running'}),
    row(6, 'decision', {status: 'waiting'}),
    row(7, 'call', {started: 90, ended: 80}),
  ];
  const tree = buildActivityTree(rows);
  assert.deepEqual(tree.range, {start: 0, span: 50});
  assert.equal(tree.running, 1, 'the turn is not a second running step');
  assert.equal(tree.failed, 1);
  assert.equal(tree.pending, 1);
  assert.equal(buildActivityTree([row(1, 'call', {started: 0, ended: 0}), rows[3]]).range, undefined);
});

test('a patch adding work to an earlier group preserves the viewport record; removal uses its next survivor', () => {
  const rows = [row(1, 'turn'), row(2, 'call', {turn: '1'}), row(3, 'turn'), row(4, 'compaction')];
  const previous = buildActivityTree(rows);
  const inserted = row(5, 'job', {turn: '1', parent: '2'});
  const next = buildActivityTree([...rows, inserted]);
  const moved = relocateActivityAnchor(previous, next, 2);
  assert.equal(next.entries[moved].row.id, '3');
  assert.equal(moved, 3);

  const rewound = buildActivityTree([rows[0], rows[1], rows[3], inserted]);
  assert.equal(rewound.entries[relocateActivityAnchor(next, rewound, moved)].row.id, '4');
});

test('keyboard navigation crosses mounted windows and reaches both ends of the timeline', () => {
  const tree = buildActivityTree(Array.from({length: 16}, (_, i) => row(i + 1, 'turn')));
  const initial = activityWindow(tree.entries.length, 0, 3);
  assert.equal(initial.start, 0);
  assert.ok(initial.end > 0 && initial.end < tree.entries.length);
  const boundary = tree.entries[initial.end - 1];
  const next = moveActivityFocus(tree, boundary, 'ArrowDown')!;
  assert.equal(next.index, initial.end, 'ArrowDown moves beyond the mounted rows');
  assert.equal(moveActivityFocus(tree, next, 'ArrowUp')?.row.id, boundary.row.id);

  const last = moveActivityFocus(tree, next, 'End')!;
  assert.equal(last.row.id, '16');
  assert.equal(moveActivityFocus(tree, last, 'ArrowDown')?.row.id, '16');
  assert.equal(moveActivityFocus(tree, last, 'Home')?.row.id, '1');
  const final = activityWindow(tree.entries.length, last.index - 2, 3);
  assert.ok(final.start <= last.index && last.index < final.end);
  const largeViewport = activityWindow(10_000, 5000, 1000);
  assert.ok(largeViewport.start <= 5000 && largeViewport.end > 5000);
  assert.equal(largeViewport.end - largeViewport.start, 100);
});
