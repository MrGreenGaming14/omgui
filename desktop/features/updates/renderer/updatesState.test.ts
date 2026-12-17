import assert from 'node:assert/strict';
import {test} from 'node:test';
import {setImmediate} from 'node:timers/promises';
import type {UpdatesApi, UpdatesOverview} from '../shared/updates';
import {createUpdatesStore} from './updatesState';

function overview(offered: string | null): UpdatesOverview {
  return {
    channel: 'stable', checkIntervalSecs: 21_600, githubRequestsLeft: null, warnings: [], previousAppVersion: null, restoredAppVersion: null, products: [{
      id: 'omp', label: 'omp', source: 'GitHub can1357/oh-my-pi', current: '1.0.0', installed: '/usr/bin/omp',
      offered, newest: offered ?? '1.0.0', changelog: '', lastCheckUnix: 100, staged: offered ? [offered] : [], held: null,
      action: offered ? 'install' : null, blocked: null, gateReport: null, error: null,
    }],
  };
}

function unused(): never { throw new Error('Unexpected updater operation'); }

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return {promise, resolve};
}

function apiFor(check: UpdatesApi['updatesCheck']): UpdatesApi {
  return {
    updatesOverview: async () => overview('1.1.0'),
    updatesCheck: check,
    updatesSetChannel: unused,
    updatesDownload: unused,
    updatesInstall: async () => null,
    updatesRestoreApp: unused,
  };
}

test('a dormant subscriber starts no overview read, check, or timer', async t => {
  t.mock.timers.enable({apis: ['setTimeout']});
  let calls = 0;
  const store = createUpdatesStore(() => {
    calls++;
    return apiFor(async () => { calls++; return overview(null); });
  });
  const unsubscribe = store.subscribe(() => assert.fail('dormant store must not notify'));
  t.mock.timers.tick(86_400_000);
  await setImmediate();
  assert.equal(calls, 0);
  assert.equal(store.getSnapshot().overview, null);
  unsubscribe();
});

test('first demand loads the overview once, then checks feeds while showing progress', async t => {
  t.mock.timers.enable({apis: ['setTimeout']});
  const overviewGate = deferred<UpdatesOverview>();
  const checkGate = deferred<UpdatesOverview>();
  let overviewReads = 0;
  let checks = 0;
  const store = createUpdatesStore(() => ({
    ...apiFor(() => { checks++; return checkGate.promise; }),
    updatesOverview: () => { overviewReads++; return overviewGate.promise; },
  }));
  let notifications = 0;
  const unsubscribe = store.subscribe(() => { notifications++; });
  store.activate();
  store.activate();
  assert.deepEqual([overviewReads, checks, store.getSnapshot().pending], [1, 0, 'Checking for updates…']);
  assert.ok(notifications > 0);

  overviewGate.resolve(overview('1.1.0'));
  await setImmediate();
  assert.deepEqual([overviewReads, checks, store.getSnapshot().overview?.products[0].offered, store.getSnapshot().pending],
    [1, 1, '1.1.0', 'Checking for updates…']);

  checkGate.resolve(overview(null));
  await setImmediate();
  assert.deepEqual([store.getSnapshot().pending, store.getSnapshot().overview?.products[0].offered, store.getSnapshot().error],
    [null, null, null]);
  unsubscribe();
});

test('the timer runs while subscribed and clears with the last subscriber without refetching', async t => {
  t.mock.timers.enable({apis: ['setTimeout']});
  let checks = 0;
  const store = createUpdatesStore(() => apiFor(async () => { checks++; return overview('1.2.0'); }));
  const first = store.subscribe(() => {});
  assert.equal(checks, 0);
  store.activate();
  await setImmediate();
  assert.equal(checks, 1);

  const second = store.subscribe(() => {});
  await setImmediate();
  assert.equal(checks, 1);
  assert.equal(store.getSnapshot().overview?.products[0].offered, '1.2.0');

  t.mock.timers.tick(21_600_000);
  await setImmediate();
  assert.equal(checks, 2);

  first();
  second();
  t.mock.timers.tick(21_600_000);
  await setImmediate();
  assert.equal(checks, 2);

  const third = store.subscribe(() => {});
  await setImmediate();
  assert.equal(checks, 2);
  t.mock.timers.tick(21_600_000);
  await setImmediate();
  assert.equal(checks, 3);
  third();
});

test('a restore keeps the current overview when accepted and reports a rejected target', async () => {
  let rejected: string | null = null;
  const store = createUpdatesStore(() => ({
    ...apiFor(async () => overview('1.1.0')),
    updatesRestoreApp: async (version: string) => {
      if (version === rejected) throw new Error('Restore target is not verified');
      return null;
    },
  }));
  await store.check();
  await store.run('Restore', api => api.updatesRestoreApp('1.0.0'));
  assert.equal(store.getSnapshot().error, null);
  assert.equal(store.getSnapshot().pending, null);
  assert.equal(store.getSnapshot().overview?.products[0].current, '1.0.0');

  rejected = '1.0.0';
  await store.run('Restore', api => api.updatesRestoreApp('1.0.0'));
  assert.equal(store.getSnapshot().error, 'Restore target is not verified');
  assert.equal(store.getSnapshot().pending, null);
});

test('an offline feed check keeps the cached update visible and a retry can clear it', async () => {
  let offline = true;
  const store = createUpdatesStore(() => apiFor(async () => {
    if (offline) throw new Error('Connection lost');
    return overview(null);
  }));
  await store.check();
  assert.equal(store.getSnapshot().error, 'Connection lost');
  assert.equal(store.getSnapshot().overview?.products[0].offered, '1.1.0');

  offline = false;
  await store.check();
  assert.equal(store.getSnapshot().error, null);
  assert.equal(store.getSnapshot().overview?.products[0].offered, null);
});

test('canceling the confirmation leaves the downloaded update available to install', async () => {
  const store = createUpdatesStore(() => apiFor(async () => overview('1.1.0')));
  await store.check();
  await store.run('Install', api => api.updatesInstall('omp', '1.1.0'));
  const state = store.getSnapshot();
  assert.equal(state.error, null);
  assert.equal(state.pending, null);
  assert.equal(state.overview?.products[0].action, 'install');
  assert.equal(state.overview?.products[0].current, '1.0.0');
});
