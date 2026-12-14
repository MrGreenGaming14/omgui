import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createNotesCloseGate} from './notesClose';

test('notes close coalesces repeated attempts and honors a pending quit', () => {
  const gate = createNotesCloseGate();
  gate.setReady(true);
  const ids: number[] = [];
  const send = (id: number) => { ids.push(id); };
  assert.equal(gate.request('close', send), true);
  const [id] = ids;
  assert.equal(gate.answer(id, 'prompt'), 'prompt');
  assert.equal(gate.request('quit', send), true);
  assert.equal(gate.request('close', send), true);
  assert.deepEqual(ids, [id]);
  assert.equal(gate.answer(id, 'allow'), 'quit');
  assert.equal(gate.answer(id, 'allow'), undefined);
});

test('restore requires its own approval and cannot replace or consume a quit', () => {
  const gate = createNotesCloseGate();
  const send = (id: number) => { current = id; };
  let current = 0;
  gate.setReady(true);
  gate.request('close', send);
  assert.equal(gate.request('restore', send), false);
  assert.equal(gate.answer(current, 'allow'), 'close');
  gate.request('restore', send);
  assert.equal(gate.answer(current, 'cancel'), 'cancel');
  gate.request('restore', send);
  gate.request('quit', send);
  assert.equal(gate.request('restore', send), false);
  assert.equal(gate.answer(current, 'allow'), 'quit');
  gate.request('restore', send);
  assert.equal(gate.answer(current, 'allow'), 'restore');
});

test('notes close cancellation and renderer replacement invalidate earlier answers', () => {
  const gate = createNotesCloseGate();
  const ids: number[] = [];
  const send = (id: number) => { ids.push(id); };
  assert.equal(gate.request('quit', send), false);
  gate.setReady(true);
  gate.request('quit', send);
  assert.equal(gate.answer(ids[0], 'cancel'), 'cancel');
  gate.request('close', send);
  assert.equal(gate.answer(ids[0], 'allow'), undefined);
  assert.equal(gate.setReady(false), true);
  gate.setReady(true);
  gate.request('close', send);
  assert.equal(gate.answer(ids[1], 'allow'), undefined);
  assert.equal(gate.answer(ids[2], 'allow'), 'close');
});
