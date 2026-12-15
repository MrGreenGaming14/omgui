import assert from 'node:assert/strict';
import test from 'node:test';
import {setImmediate as nextTurn} from 'node:timers/promises';
import type {DetailedJamRun, JamApi, JamRun, JamSnapshot} from '../shared/jam';
import {JamSession} from './jamSession';

type Deferred<T> = {promise: Promise<T>; resolve: (value: T) => void; reject: (cause: Error) => void};

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (cause: Error) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return {promise, resolve, reject};
}

function setup(jamAction: JamApi['jamAction'] = async () => {}) {
  const reads: (Deferred<JamSnapshot | null> & {args: Parameters<JamApi['jamSnapshot']>})[] = [];
  const store = new JamSession('lead', {jamAction, jamSnapshot(...args) {
    const response = deferred<JamSnapshot | null>();
    reads.push({...response, args});
    return response.promise;
  }});
  return {store, reads};
}

function snapshot(revision: string, runs: JamRun[] = []): JamSnapshot {
  return {root: revision === '' ? null : 'lead', revision, channels: [], members: [], posts: [], runs};
}

test('subscribers share a poll through resubscription and preserve the no-board revision', async () => {
  const {store, reads} = setup();
  const first = store.subscribe(() => {});
  const second = store.subscribe(() => {});
  assert.deepEqual(reads.map(r => r.args), [['lead', null, null, 25_000]]);
  first();
  reads[0].resolve(snapshot(''));
  await nextTurn();
  assert.deepEqual(reads[1].args, ['lead', '', null, 25_000]);

  second();
  const third = store.subscribe(() => {});
  assert.equal(reads.length, 2);
  reads[1].resolve(null);
  await nextTurn();
  assert.deepEqual(reads[2].args, ['lead', '', null, 25_000]);
  third();
  reads[2].resolve(null);
  await nextTurn();
  assert.equal(reads.length, 3);

  const fourth = store.subscribe(() => {});
  assert.deepEqual(reads[3].args, ['lead', '', null, 25_000]);
  fourth();
  reads[3].resolve(null);
});

test('selecting a different run replaces its detail even when the board revision is unchanged', async () => {
  const {store, reads} = setup();
  const unsubscribe = store.subscribe(() => {});
  const previous: DetailedJamRun = {
    id: 'archive-a', title: 'A', state: 'finished', outcome: null, openIncidents: 0, detailed: true,
    nodes: [], edges: [], positions: {}, activity: [], incidents: [],
  };
  const next: JamRun = {id: 'archive-b', title: 'B', state: 'finished', outcome: null, openIncidents: 0, detailed: false};
  const revision = 'lead:1:1';
  reads[0].resolve(snapshot(revision, [previous, next]));
  await nextTurn();
  const change = store.setDetail(next.id);
  reads[2].resolve(snapshot(revision, [
    {id: previous.id, title: previous.title, state: previous.state, outcome: null, openIncidents: 0, detailed: false},
    {...previous, id: next.id, title: next.title},
  ]));
  await change;
  assert.deepEqual(store.read().snapshot?.runs.map(run => [run.id, run.detailed]), [
    [previous.id, false],
    [next.id, true],
  ]);
  unsubscribe();
  reads[1].resolve(null);
});

test('detail and mutation reads supersede overlapping requests without waiting for the poll', async () => {
  const mutation = deferred<void>();
  const {store, reads} = setup(() => mutation.promise);
  const painted: string[] = [];
  const unsubscribe = store.subscribe(() => {
    const revision = store.read().snapshot?.revision;
    if (revision !== undefined) painted.push(revision);
  });
  const earlier = store.setDetail('archive-a');
  const later = store.setDetail('archive-b');
  assert.equal(store.read().detail, 'archive-b');
  assert.deepEqual(reads.slice(1).map(r => r.args), [
    ['lead', null, 'archive-a', 0],
    ['lead', null, 'archive-b', 0],
  ]);

  const act = store.act({kind: 'cancel', run: 'live'});
  assert.equal(reads.length, 3);
  mutation.resolve(undefined);
  await nextTurn();
  assert.deepEqual(reads[3].args, ['lead', null, 'archive-b', 0]);
  const updated = snapshot('lead:1:4');
  reads[3].resolve(updated);
  await act;

  reads[0].resolve(snapshot('lead:1:1'));
  reads[1].resolve(snapshot('lead:1:2'));
  reads[2].resolve(snapshot('lead:1:3'));
  await Promise.all([earlier, later]);
  assert.deepEqual(painted, [updated.revision]);
  assert.equal(store.read().snapshot, updated);
  assert.deepEqual(reads[4].args, ['lead', updated.revision, 'archive-b', 25_000]);
  unsubscribe();
  reads[4].resolve(null);
});

test('poll failures keep the last good snapshot and back off before retrying', async t => {
  t.mock.timers.enable({apis: ['setTimeout']});
  const {store, reads} = setup();
  const unsubscribe = store.subscribe(() => {});
  const current = snapshot('lead:1:1');
  reads[0].resolve(current);
  await nextTurn();
  reads[1].reject(new Error('Jam unavailable'));
  await nextTurn();
  assert.equal(store.read().snapshot, current);
  assert.equal(store.read().error, 'Jam unavailable');

  t.mock.timers.tick(1_999);
  await nextTurn();
  assert.equal(reads.length, 2);
  t.mock.timers.tick(1);
  await nextTurn();
  assert.deepEqual(reads[2].args, ['lead', current.revision, null, 25_000]);
  reads[2].resolve(null);
  await nextTurn();
  assert.equal(store.read().snapshot, current);
  assert.equal(store.read().error, undefined);
  unsubscribe();
  reads[3].resolve(null);
});
