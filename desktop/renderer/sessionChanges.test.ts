import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {SessionChanges} from '../shared/api';
import {affectsSessionList, createSessionChangeFeed, type SessionInvalidation} from './sessionChanges';

test('text batches leave the sidebar alone without swallowing another session’s state change', () => {
  const batch: SessionInvalidation = {resync: false, removed: [], changed: ['a'], deltas: [
    {session: 'a', stream: 'live', from: 0, to: 1, role: 'assistant', text: 'answer', id: 'reply'},
  ]};
  assert.equal(affectsSessionList(batch), false);
  assert.equal(affectsSessionList({...batch, changed: ['a', 'b']}), true);
  assert.equal(affectsSessionList({...batch, removed: ['b']}), true);
  assert.equal(affectsSessionList({...batch, resync: true}), true);
  assert.equal(affectsSessionList({...batch, deltas: undefined}), true);
});

test('the fallback resyncs during outages and stops after the feed recovers', t => {
  t.mock.timers.enable({apis: ['setInterval']});
  const feed = createSessionChangeFeed();
  const updates: SessionInvalidation[] = [];
  feed.subscribe(changes => updates.push(changes));
  let receive!: (changes: SessionChanges | null) => void;
  const disconnect = feed.connect(listener => {
    receive = listener;
    return () => {};
  });
  const baseline = {cursor: '1', resync: true, changed: [], removed: []};
  receive(baseline);
  t.mock.timers.tick(60_000);
  assert.deepEqual(updates.splice(0), [baseline]);

  receive(null);
  receive(null);
  assert.deepEqual(updates.splice(0), [{resync: true, changed: [], removed: []}]);
  t.mock.timers.tick(4_000);
  assert.deepEqual(updates.splice(0), [{resync: true, changed: [], removed: []}]);

  const recovered = {...baseline, cursor: '2'};
  const change = {cursor: '3', resync: false, changed: ['a'], removed: ['b']};
  receive(recovered);
  receive(change);
  t.mock.timers.tick(60_000);
  assert.deepEqual(updates.splice(0), [recovered, change]);
  disconnect();
});
