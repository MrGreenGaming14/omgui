import assert from 'node:assert/strict';
import {test} from 'node:test';
import {
  parseHostName, parseNativeId, parseRemoteShellOverview, parseRemoteShellRead, REMOTE_SHELL_KEYS,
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
  assert.equal(parsed.hostKeys[0]?.port, 2222);
  assert.equal(parsed.hostKeys[0]?.changed, true);
});

test('rejects malformed shell overviews and host key questions', () => {
  assert.throws(() => parseRemoteShellOverview(JSON.stringify({...overview, shells: [{id: '0', host: 'build-box', state: 'running', message: null}]})),
    /Invalid remote shell id/);
  assert.throws(() => parseRemoteShellOverview(JSON.stringify({...overview, shells: [{id: '1', host: 'build-box', state: 'paused', message: null}]})),
    /Invalid remote shell state/);
  assert.throws(() => parseRemoteShellOverview(JSON.stringify({...overview, hosts: ['build box']})), /Invalid remote host/);
  assert.throws(() => parseRemoteShellOverview(JSON.stringify({
    ...overview, hostKeys: [{...overview.hostKeys[0], port: 70_000}],
  })), /Invalid host key/);
});

test('parses shell output with its cursor and truncation flag', () => {
  const parsed = parseRemoteShellRead(JSON.stringify({state: 'running', message: null, output: 'hello', cursor: 5, truncated: false}));
  assert.deepEqual(parsed, {state: 'running', message: null, output: 'hello', cursor: 5, truncated: false});
  assert.throws(() => parseRemoteShellRead(JSON.stringify({state: 'running', message: null, output: 'hello', cursor: -1, truncated: false})),
    /Invalid remote shell output/);
  assert.throws(() => parseRemoteShellRead(JSON.stringify({state: 'running', message: null, output: 'x', cursor: 1.5, truncated: false})),
    /Invalid remote shell output/);
  assert.throws(() => parseRemoteShellRead(JSON.stringify({state: 'running', message: null, output: 'x', cursor: 1, truncated: 'no'})),
    /Invalid remote shell output/);
});

test('host names are names, never paths or commands', () => {
  assert.equal(parseHostName('build-box.example'), 'build-box.example');
  for (const bad of ['', 'has space', '/etc/passwd', 'a\\b', 'line\nbreak']) {
    assert.throws(() => parseHostName(bad), /Invalid remote host/, bad);
  }
});

test('native ids are positive decimal numbers and keys are control bytes', () => {
  assert.equal(parseNativeId('1'), '1');
  for (const bad of ['0', '01', '-1', ''] ) assert.throws(() => parseNativeId(bad), /Invalid remote shell id/, bad);
  assert.equal(REMOTE_SHELL_KEYS.interrupt, '\x03');
  assert.equal(REMOTE_SHELL_KEYS.eof, '\x04');
});
