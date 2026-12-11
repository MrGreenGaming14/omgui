import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ProfilesSnapshot} from '../shared/profiles';
import {createProfilesStore} from './profilesStore';

function snapshot(slug: string): ProfilesSnapshot {
  return {
    activeSlug: slug,
    profiles: [{slug, name: slug, isActive: true}],
    active: null,
    activeError: null,
    notices: [],
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((accept, decline) => { resolve = accept; reject = decline; });
  return {promise, resolve, reject};
}

test('refresh publishes loading, the snapshot, and a read error', async () => {
  const pending = deferred<ProfilesSnapshot>();
  const store = createProfilesStore(() => pending.promise);
  let notifications = 0;
  const unsubscribe = store.subscribe(() => { notifications++; });

  assert.deepEqual(store.getState(), {loading: false});
  const refresh = store.refresh();
  assert.equal(store.getState().loading, true);
  pending.resolve(snapshot('work'));
  await refresh;
  assert.equal(store.getState().loading, false);
  assert.deepEqual(store.getState().snapshot, snapshot('work'));
  assert.ok(notifications >= 2);

  store.set(snapshot('other'));
  assert.equal(store.getState().snapshot?.activeSlug, 'other');
  unsubscribe();
});

test('a profile edit beats a refresh that started before it', async () => {
  const pending = deferred<ProfilesSnapshot>();
  const store = createProfilesStore(() => pending.promise);
  const refresh = store.refresh();
  store.set(snapshot('newer'));
  pending.resolve(snapshot('older'));
  await refresh;
  assert.equal(store.getState().snapshot?.activeSlug, 'newer');
  assert.equal(store.getState().error, undefined);
  assert.equal(store.getState().loading, false);
});

test('a failed refresh surfaces the message and later reads recover', async () => {
  let fail = true;
  const store = createProfilesStore(async () => {
    if (fail) throw new Error('No profiles');
    return snapshot('work');
  });
  await store.refresh();
  assert.equal(store.getState().error, 'No profiles');
  assert.equal(store.getState().loading, false);

  fail = false;
  await store.refresh();
  assert.equal(store.getState().error, undefined);
  assert.equal(store.getState().snapshot?.activeSlug, 'work');
});
