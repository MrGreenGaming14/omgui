import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {NotesCloseAnswer} from '../../shared/notes';
import {createNotesUnloadGuard} from './notesUnload';

function setup(probe: (id: number) => NotesCloseAnswer | undefined) {
  let reloads = 0;
  const guard = createNotesUnloadGuard(() => { reloads++; });
  const asked: number[] = [];
  guard.subscribe(id => {
    asked.push(id);
    void Promise.resolve().then(() => {
      const answer = probe(id);
      if (answer) guard.answer(id, answer);
    });
  });
  async function unload() {
    let prevented = false;
    guard.request();
    await Promise.resolve();
    await Promise.resolve();
    guard.decide({preventDefault() { prevented = true; }});
    return prevented;
  }
  return {guard, asked, unload, reloads: () => reloads};
}

test('clean notes let the page unload without a prompt or reload', async () => {
  const {guard, unload, reloads} = setup(() => 'allow');
  assert.equal(await unload(), false);
  assert.equal(reloads(), 0);
  guard.restore();
  assert.equal(reloads(), 1);
});

test('dirty or unsettled notes block unload until the in-page prompt settles', async () => {
  const {guard, asked, unload, reloads} = setup(id => id === 1 ? 'prompt' : undefined);
  assert.equal(await unload(), true);
  assert.equal(await unload(), true);
  assert.deepEqual(asked, [1]);
  guard.restore();
  assert.equal(reloads(), 0);
  guard.answer(1, 'cancel');
  assert.equal(await unload(), true);
  assert.deepEqual(asked, [1, 2]);
  guard.answer(1, 'allow');
  assert.equal(reloads(), 0);
  guard.answer(2, 'allow');
  assert.equal(reloads(), 1);
});

test('only one listener may register, and unsubscribing drops a pending close', async () => {
  let reloads = 0;
  const guard = createNotesUnloadGuard(() => { reloads++; });
  const stop = guard.subscribe(() => {});
  assert.throws(() => guard.subscribe(() => {}), TypeError);
  guard.request();
  stop();
  guard.answer(1, 'allow');
  let prevented = false;
  guard.decide({preventDefault() { prevented = true; }});
  assert.equal(prevented, false);
  assert.equal(reloads, 0);
  guard.subscribe(() => {});
});
