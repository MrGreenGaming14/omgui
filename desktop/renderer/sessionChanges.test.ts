import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {SessionChanges} from '../shared/api';
import {createSessionChangeFeed, type SessionInvalidation} from './sessionChanges';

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
