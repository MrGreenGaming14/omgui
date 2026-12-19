import assert from 'node:assert/strict';
import {test} from 'node:test';
import {installElectron, isTransientDownloadFailure} from './install-electron.mjs';

function scripted(results, sleeps = []) {
  const calls = [];
  const output = [];
  const run = script => {
    const result = results[calls.length];
    calls.push(script);
    return result;
  };
  const report = (stdout, stderr) => {
    output.push(`${stdout}${stderr}`);
  };
  const sleep = delay => sleeps.push(delay);
  return {calls, output, sleep, sleeps, run, report};
}

test('install-electron retries a transient fetch failure and succeeds on a later attempt', () => {
  const fixture = scripted([
    {status: 1, stdout: '', stderr: 'TypeError: fetch failed\n    at FetchDownloader.download'},
    {status: 0, stdout: '', stderr: ''},
  ]);
  const result = installElectron({script: '/electron/install.js', delays: [10, 20], ...fixture});
  assert.deepEqual(result, {ok: true, attempts: 2});
  assert.deepEqual(fixture.calls, ['/electron/install.js', '/electron/install.js']);
  assert.deepEqual(fixture.sleeps, [10]);
  assert.match(fixture.output[0], /fetch failed/);
  assert.match(fixture.output[1], /transient download failure \(attempt 1\/3\); retrying in 10ms/);
});

test('install-electron fails closed on checksum mismatches without retrying', () => {
  const fixture = scripted([
    {status: 1, stdout: '', stderr: 'Error: Generated checksum for "electron-v45.7.0-win32-x64.zip" did not match expected checksum.'},
    {status: 0, stdout: '', stderr: ''},
  ]);
  const result = installElectron({script: '/electron/install.js', delays: [10, 20], ...fixture});
  assert.deepEqual(result, {ok: false, attempts: 1, status: 1});
  assert.equal(fixture.calls.length, 1);
  assert.deepEqual(fixture.sleeps, []);
});

test('install-electron stops after the configured attempts and reports the last failure', () => {
  const transient = {status: 1, stdout: '', stderr: 'TypeError: fetch failed\n    at FetchDownloader.download'};
  const fixture = scripted([transient, transient, transient, {status: 0, stdout: '', stderr: ''}]);
  const result = installElectron({script: '/electron/install.js', delays: [10, 20], ...fixture});
  assert.deepEqual(result, {ok: false, attempts: 3, status: 1});
  assert.equal(fixture.calls.length, 3);
  assert.deepEqual(fixture.sleeps, [10, 20]);
});

test('install-electron treats fatal installer errors as non-retryable and forwards output', () => {
  const fixture = scripted([{status: 1, stdout: 'partial output', stderr: 'Error: EPERM: operation not permitted'}]);
  const result = installElectron({script: '/electron/install.js', delays: [10], ...fixture});
  assert.deepEqual(result, {ok: false, attempts: 1, status: 1});
  assert.deepEqual(fixture.sleeps, []);
  assert.equal(fixture.output.length, 1);
  assert.match(fixture.output[0], /partial output/);
});

test('install-electron classifies transient network responses and rejects integrity failures', () => {
  assert.equal(isTransientDownloadFailure('Error: Response code 503 (Service Unavailable) for https://example.invalid/electron.zip'), true);
  assert.equal(isTransientDownloadFailure('TypeError: fetch failed\n  cause: Error: read ECONNRESET'), true);
  assert.equal(isTransientDownloadFailure('Error: Generated checksum for "electron.zip" did not match expected checksum.'), false);
  assert.equal(isTransientDownloadFailure('Error: fetch failed while unpacking: did not match expected checksum'), false);
});
