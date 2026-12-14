import assert from 'node:assert/strict';
import {test} from 'node:test';
import {
  parseHostName, parseNativeId, parseRemoteShellOverview, parseRemoteShellRead,
} from './remoteShell';

const overview = {
  hosts: ['build-box', 'relay.example'],
  problems: ['old: unknown host'],
  shells: [{id: '2', host: 'build-box', state: 'running', message: null}, {id: '1', host: 'relay.example', state: 'exited', message: 'The shell on relay.example exited with code 0.'}],
  hostKeys: [{id: '7', host: 'new-box', hostname: 'new-box.example', port: 2222, keyType: 'ssh-ed25519', fingerprint: 'SHA256:abc', changed: true}],
};

test('parses remote hosts, open shells and host key questions', () => {
  const parsed = parseRemoteShellOverview(JSON.stringify(overview));
  assert.deepEqual(parsed.hosts, ['build-box', 'relay.example']);
  assert.deepEqual(parsed.problems, ['old: unknown host']);
  assert.deepEqual(parsed.shells[1], {id: '1', host: 'relay.example', state: 'exited', message: 'The shell on relay.example exited with code 0.'});
  assert.deepEqual(parsed.hostKeys, overview.hostKeys);

  for (const [change, error] of [
    [{shells: [{...overview.shells[0], id: '0'}]}, /Invalid remote shell id/],
    [{shells: [{...overview.shells[0], state: 'paused'}]}, /Invalid remote shell state/],
    [{hosts: ['build box']}, /Invalid remote host/],
    [{hostKeys: [{...overview.hostKeys[0], port: 70_000}]}, /Invalid host key/],
  ] as const) {
    assert.throws(() => parseRemoteShellOverview(JSON.stringify({...overview, ...change})), error);
  }
});

test('parses shell output with its cursor and truncation flag', () => {
  const sample = {state: 'running', message: null, output: 'hello\n', cursor: 27, truncated: true};
  assert.deepEqual(parseRemoteShellRead(JSON.stringify(sample)), sample);
  for (const change of [{cursor: -1}, {cursor: 1.5}, {truncated: 'no'}]) {
    assert.throws(() => parseRemoteShellRead(JSON.stringify({...sample, ...change})), /Invalid remote shell output/);
  }
});

test('host names are names, never paths or commands', () => {
  assert.equal(parseHostName('build-box.example'), 'build-box.example');
  for (const bad of ['', 'has space', '/etc/passwd', 'a\\b', 'line\nbreak']) {
    assert.throws(() => parseHostName(bad), /Invalid remote host/, bad);
  }
});

test('native shell ids are positive decimal numbers', () => {
  assert.equal(parseNativeId('1'), '1');
  for (const bad of ['0', '01', '-1', '']) assert.throws(() => parseNativeId(bad), /Invalid remote shell id/, bad);
});
