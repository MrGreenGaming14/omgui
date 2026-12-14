import assert from 'node:assert/strict';
import {test} from 'node:test';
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
