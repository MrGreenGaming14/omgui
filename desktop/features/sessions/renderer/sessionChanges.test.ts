import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {SessionChanges} from '../../../app/shared/api';
import type {SessionInvalidation} from '../../../ui/sessionFeed';
import {createSessionChangeFeed} from './sessionChanges';

test('text-only IDs do not hide a removal, resync or later structural change from the sidebar', () => {
  const feed = createSessionChangeFeed();
  const updates: SessionInvalidation[] = [];
  feed.subscribe(change => updates.push(change));
  const batch: SessionInvalidation = {resync: false, removed: [], changed: ['a'], deltas: [
    {session: 'a', stream: 'live', from: 0, to: 1, role: 'assistant', text: 'answer', id: 'reply'},
  ]};
  feed.publish(batch);
  feed.publish({...batch, removed: ['b']});
  feed.publish({...batch, resync: true});
  feed.publish({resync: false, removed: [], changed: ['a']});
  assert.deepEqual(updates, [
    {resync: false, removed: ['b'], changed: []},
    {resync: true, removed: [], changed: []},
    {resync: false, removed: [], changed: ['a']},
  ]);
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

test('recovery without a baseline invalidates stale controls even on an empty push', () => {
  const feed = createSessionChangeFeed();
  const updates: SessionInvalidation[] = [];
  feed.subscribe(change => updates.push(change), 'active');
  const disconnect = feed.connect(receive => {
    receive(null);
    receive({cursor: '2', resync: false, changed: [], removed: []});
    return () => {};
  });
  disconnect();
  assert.deepEqual(updates.map(change => change.resync), [true, true]);
});

test('only transcripts see streaming text, even alongside another session finishing or disappearing', () => {
  const feed = createSessionChangeFeed();
  const delta = {session: 'a', stream: 'stream', from: 0, to: 1, id: '2', role: 'assistant', text: 'reply'} as const;
  const text = {changed: ['a'], removed: [], resync: false, deltas: [delta]};
  const mixed = {...text, changed: ['a', 'b'], removed: ['c']};
  const transcripts: SessionInvalidation[] = [];
  const catalog: SessionInvalidation[] = [];
  const refreshed: string[] = [];
  feed.subscribeMessages(changes => transcripts.push(changes));
  feed.subscribe(changes => catalog.push(changes));
  for (const id of ['a', 'b', 'c']) feed.subscribe(() => refreshed.push(id), id);
  feed.publish(text);
  feed.publish(mixed);
  assert.deepEqual(transcripts, [text, mixed]);
  assert.deepEqual(catalog, [{changed: ['b'], removed: ['c'], resync: false}]);
  assert.deepEqual(refreshed, ['b', 'c']);
});
