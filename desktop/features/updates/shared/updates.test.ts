import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseUpdatesOverview, updateCount} from './updates';
import {updatesRequests} from './wiring';
import type {UpdateProduct} from './api';

const omp: UpdateProduct = {
  id: 'omp', label: 'omp', source: 'GitHub can1357/oh-my-pi', current: '1.0.0', installed: '/usr/bin/omp',
  offered: '1.1.0', newest: '1.1.0', changelog: '', lastCheckUnix: 100, staged: [], held: null,
  action: 'download', blocked: null, gateReport: null, error: null,
};

test('install and download accept only a managed product and an explicit version', () => {
  assert.deepEqual(updatesRequests.updatesInstall.parse(['omp', '1.2.3-rc.1+build.2']), ['omp', '1.2.3-rc.1+build.2']);
  for (const request of [updatesRequests.updatesDownload, updatesRequests.updatesInstall]) {
    assert.deepEqual(request.parse(['app', '1.2.3-nightly.4']), ['app', '1.2.3-nightly.4']);
    for (const target of [
      ['app', '../1.2.3'], ['app', '1.2.3', '/tmp/omgui'], ['opencode', '1.2.3'], ['../omp', '1.2.3'], ['omp', 'https://download.invalid'],
      ['omp', '1.2.3\n'], ['omp', '1.2.3', '/tmp/alternative-store'], ['omp'],
    ]) assert.throws(() => request.parse(target), TypeError);
  }
  assert.throws(() => updatesRequests.updatesCheck.parse(['https://alternative-feed.invalid']), TypeError);
  assert.throws(() => updatesRequests.updatesSetChannel.parse(['anything']), TypeError);
});

test('restore accepts only an explicit version, never a product, path or extra argument', () => {
  assert.deepEqual(updatesRequests.updatesRestoreApp.parse(['1.2.3-rc.1+build.2']), ['1.2.3-rc.1+build.2']);
  for (const target of [
    ['../1.2.3'], ['1.2.3\n'], ['https://download.invalid'], ['app', '1.2.3'], ['1.2.3', '/tmp/omgui'],
    ['/tmp/omgui'], [''], [],
  ]) assert.throws(() => updatesRequests.updatesRestoreApp.parse(target), TypeError);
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
  const products: UpdateProduct[] = [
    omp,
    {...omp, id: 'codex', current: null, action: null},
    {...omp, id: 'claude', offered: null, held: '1.1.0', action: null},
    {...omp, id: 'agy', offered: null, newest: '1.0.0', action: null},
  ];
  assert.equal(updateCount(products), 2);
});

test('Electron can offer an unblocked app update, but not a blocked or unmanaged install', () => {
  const release = {...omp, id: 'app', label: 'Oh My GUI', blocked: null};
  const overview = {channel: 'stable', checkIntervalSecs: 21_600, githubRequestsLeft: null, warnings: [], previousAppVersion: null, restoredAppVersion: null};
  const status = parseUpdatesOverview(JSON.stringify({...overview, products: [{...release, action: null}]}));
  assert.equal(updateCount(status.products), 1);
  for (const action of ['download', 'install']) {
    assert.equal(parseUpdatesOverview(JSON.stringify({...overview, products: [{...release, action}]})).products[0].action, action);
  }
  for (const invalid of [{...release, blocked: 'Unsupported platform'}, {...release, id: 'opencode'}]) {
    assert.throws(() => parseUpdatesOverview(JSON.stringify({...overview, products: [{...invalid, action: 'install'}]})), /Invalid native update overview/);
  }
});
