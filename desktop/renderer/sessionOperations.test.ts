import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {DeliveryOutcome, SendOutcome} from '../shared/api';
import {createDraftStore} from './draftStore';
import {emptyDraft} from './promptDraft';
import {createSessionOperations} from './sessionOperations';

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((accept, decline) => { resolve = accept; reject = decline; });
  return {promise, resolve, reject};
}

function delivery() {
  const drafts = createDraftStore();
  const navigation = {current: 0};
  const receipt = deferred<DeliveryOutcome>();
  const queued = deferred<void>();
  const submitted = {...emptyDraft, text: 'first'};
  drafts.setDraft('a', submitted);
  const calls: string[] = [];
  const api = {
    async send(): Promise<SendOutcome> {
      calls.push('send');
      return {state: 'queued', receipt: 'ticket', rowId: 'row'};
    },
    awaitDelivery(id: string, ticket: string) {
      calls.push(`${id}:${ticket}`);
      queued.resolve();
      return receipt.promise;
    },
    async withdrawQueuedMessage(id: string, ticket: string) { calls.push(`withdraw ${id}:${ticket}`); },
    async interrupt() { throw new Error('offline'); },
    async reconnectSession() { throw new Error('offline'); },
  };
  const store = createSessionOperations({api, drafts, navigation, transcripts: {getSnapshot: () => ({id: null})},
    focusEditor: () => calls.push('focus'), invalidateHistory: () => calls.push('refresh')});
  return {api, store, drafts, submitted, calls, navigation, receipt, queued: queued.promise};
}

test('a deleted session drains its receipt without restoring a late rejected draft', async () => {
  const {store, submitted, drafts, calls, receipt} = delivery();
  const sending = store.send('a', submitted);
  store.clear('a');
  receipt.resolve({state: 'rejected', message: 'late'});
  await sending;
  assert.deepEqual(calls, ['send', 'a:ticket']);
  assert.equal(store.get('a'), undefined);
  assert.equal(drafts.getSnapshot('a').draft, emptyDraft);
});

test('editing a queued message restores once and never focuses a different session', async () => {
  const {store, submitted, drafts, calls, navigation, receipt, queued} = delivery();
  const sending = store.send('a', submitted);
  await store.send('a', submitted);
  await queued;
  await store.withdrawQueued('a', 'row', 'edit');
  await store.withdrawQueued('a', 'row', 'cancel');
  navigation.current++;
  receipt.resolve({state: 'withdrawn'});
  await sending;
  assert.deepEqual(calls, ['send', 'a:ticket', 'refresh', 'withdraw a:ticket', 'refresh']);
  assert.equal(drafts.getSnapshot('a').draft.text, 'first');
  assert.equal(store.get('a')?.queued, undefined);
  assert.deepEqual(store.get('a')?.outgoing, []);
});

test('an older receipt cannot end a newer send, and lost confirmation never resubmits', async () => {
  const {api, store, submitted, drafts, receipt, queued} = delivery();
  const first = store.send('a', submitted);
  await queued;
  const second = deferred<SendOutcome>();
  api.send = () => second.promise;
  const sending = store.send('a', {...submitted, text: 'second'});
  receipt.reject(new Error('disconnected'));
  await first;
  assert.equal(store.get('a')?.send, true);
  assert.match(store.get('a')!.deliveryFailure!.message, /disconnected/);
  second.resolve({state: 'accepted'});
  await sending;
  assert.equal(store.get('a')?.send, false);
  assert.deepEqual(store.get('a')?.outgoing?.map(item => item.message.text), ['second']);
  assert.equal(drafts.getSnapshot('a').draft, emptyDraft);
});
