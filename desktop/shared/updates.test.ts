import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseUpdatesOverview, updateCount, updatesRequests, type UpdateProduct} from './updates';

const omp: UpdateProduct = {
  id: 'omp', label: 'omp', source: 'GitHub can1357/oh-my-pi', current: '1.0.0', installed: '/usr/bin/omp',
  offered: '1.1.0', newest: '1.1.0', changelog: '', lastCheckUnix: 100, staged: [], held: null,
  action: 'download', blocked: null, gateReport: null, error: null,
};

test('update requests name versions and managed products, not download URLs or destination paths', () => {
  const {updatesInstall, updatesDownload, updatesRestoreApp, updatesCheck, updatesSetChannel} = updatesRequests;
  const version = '1.2.3-rc.1+build.2';
  for (const request of [updatesInstall, updatesDownload]) {
    assert.deepEqual(request.parse(['app', version]), ['app', version]);
    assert.throws(() => request.parse(['opencode', version]), /Invalid update target/, request.channel);
    assert.throws(() => request.parse(['app', version, '/tmp/alternative-store']), /expects 2 arguments/, request.channel);
  }
  assert.deepEqual(updatesRestoreApp.parse([version]), [version]);
  for (const invalid of ['../1.2.3', '1.2.3\n', 'https://download.invalid', '/tmp/omgui', '']) {
    assert.throws(() => updatesRestoreApp.parse([invalid]), /Invalid update version/);
  }
  assert.throws(() => updatesInstall.parse(['omp', '../1.2.3']), /Invalid update version/);
  assert.throws(() => updatesDownload.parse(['omp', 'https://download.invalid']), /Invalid update version/);
  assert.throws(() => updatesRestoreApp.parse(['app', version]), /expects 1 arguments/);
  assert.throws(() => updatesCheck.parse(['https://alternative-feed.invalid']), /expects 0 arguments/);
  assert.throws(() => updatesSetChannel.parse(['anything']), /Invalid app update channel/);
});

test('the overview reports the previous managed app version, a pending restore, or that none exists', () => {
  const overview = {channel: 'stable', checkIntervalSecs: 21_600, githubRequestsLeft: null, warnings: [], products: [],
    previousAppVersion: null, restoredAppVersion: null};
  assert.equal(parseUpdatesOverview(JSON.stringify({...overview, previousAppVersion: '0.9.0'})).previousAppVersion, '0.9.0');
  assert.equal(parseUpdatesOverview(JSON.stringify(overview)).previousAppVersion, null);
  assert.equal(parseUpdatesOverview(JSON.stringify({...overview, restoredAppVersion: '0.9.0'})).restoredAppVersion, '0.9.0');
  const {previousAppVersion: _previous, ...withoutPrevious} = overview;
  const {restoredAppVersion: _restored, ...withoutRestored} = overview;
  for (const invalid of [withoutPrevious, withoutRestored, {...overview, previousAppVersion: 1},
    {...overview, previousAppVersion: ['0.9.0']}, {...overview, restoredAppVersion: 2}]) {
    assert.throws(() => parseUpdatesOverview(JSON.stringify(invalid)), /Invalid native update overview/);
  }
});

test('the badge counts available and held updates only for detected installs', () => {
  const products: [UpdateProduct, number][] = [
    [omp, 1],
    [{...omp, id: 'codex', current: null, action: null}, 0],
    [{...omp, id: 'claude', offered: null, held: '1.1.0', action: null}, 1],
    [{...omp, id: 'agy', offered: null, newest: '1.0.0', action: null}, 0],
    [{...omp, id: 'app', action: null}, 1],
  ];
  for (const [product, count] of products) assert.equal(updateCount([product]), count, product.id);
  assert.equal(updateCount(products.map(([product]) => product)), 3);
});

test('Electron can offer an unblocked app update, but not a blocked or unmanaged install', () => {
  const release = {...omp, id: 'app', label: 'Oh My GUI', blocked: null};
  const overview = {channel: 'stable', checkIntervalSecs: 21_600, githubRequestsLeft: null, warnings: [], previousAppVersion: null, restoredAppVersion: null};
  for (const action of ['download', 'install']) {
    assert.equal(parseUpdatesOverview(JSON.stringify({...overview, products: [{...release, action}]})).products[0].action, action);
  }
  for (const invalid of [{...release, blocked: 'Unsupported platform'}, {...release, id: 'opencode'}]) {
    assert.throws(() => parseUpdatesOverview(JSON.stringify({...overview, products: [{...invalid, action: 'install'}]})), /Invalid native update overview/);
  }
});
