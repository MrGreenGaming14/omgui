import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseUpdatesOverview, updateCount, updatesRequests, type UpdateProduct} from './updates';

const omp: UpdateProduct = {
  id: 'omp', label: 'omp', source: 'GitHub can1357/oh-my-pi', current: '1.0.0', installed: '/usr/bin/omp',
  offered: '1.1.0', newest: '1.1.0', changelog: '', lastCheckUnix: 100, staged: [], held: null,
  action: 'download', blocked: null, gateReport: null, error: null,
};

test('an install or download request can only name an explicit harness release', () => {
  assert.deepEqual(updatesRequests.updatesInstall.parse(['omp', '1.2.3-rc.1+build.2']), ['omp', '1.2.3-rc.1+build.2']);
  for (const request of [updatesRequests.updatesDownload, updatesRequests.updatesInstall]) {
    for (const target of [
      ['app', '1.2.3'], ['opencode', '1.2.3'], ['../omp', '1.2.3'], ['omp', 'https://download.invalid'],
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

test('an app release can be advertised but never exposed as an Electron install action', () => {
  const release = {...omp, id: 'app', label: 'Oh My GUI', blocked: 'No Electron asset'};
  const overview = {channel: 'stable', checkIntervalSecs: 21_600, githubRequestsLeft: null, warnings: []};
  const status = parseUpdatesOverview(JSON.stringify({...overview, products: [{...release, action: null}]}));
  assert.equal(updateCount(status.products), 1);
  assert.throws(() => parseUpdatesOverview(JSON.stringify({...overview, products: [{...release, action: 'install'}]})), /Invalid native update overview/);
});
