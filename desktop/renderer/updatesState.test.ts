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
    updatesInstall: unused,
    updatesRestoreApp: unused,
  };
}

test('an unsuccessful or null operation leaves the cached update available', async () => {
  const offered = overview('1.1.0');
  const store = createUpdatesStore(() => apiFor(async () => offered));
  await store.check();

  const installing = store.run('Install', async () => { throw new Error('Installation refused'); });
  assert.equal(store.getSnapshot().pending, 'Install');
  await installing;
  assert.deepEqual(store.getSnapshot(), {overview: offered, pending: null, error: 'Installation refused'});

  await store.run('Install', async () => null);
  assert.deepEqual(store.getSnapshot(), {overview: offered, pending: null, error: null});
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

