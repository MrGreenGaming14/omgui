import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseUpdatesOverview, updateCount, updatesRequests, type UpdateProduct} from './updates';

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
  const overview = {channel: 'stable', checkIntervalSecs: 21_600, githubRequestsLeft: null, warnings: []};
  const status = parseUpdatesOverview(JSON.stringify({...overview, products: [{...release, action: null}]}));
  assert.equal(updateCount(status.products), 1);
  for (const action of ['download', 'install']) {
    assert.equal(parseUpdatesOverview(JSON.stringify({...overview, products: [{...release, action}]})).products[0].action, action);
  }
  for (const invalid of [{...release, blocked: 'Unsupported platform'}, {...release, id: 'opencode'}]) {
    assert.throws(() => parseUpdatesOverview(JSON.stringify({...overview, products: [{...invalid, action: 'install'}]})), /Invalid native update overview/);
  }
});
