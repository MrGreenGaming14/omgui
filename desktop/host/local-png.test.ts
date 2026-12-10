import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import {requests} from '../shared/ipc';
import {isPngLink, localPngPath, referenceName} from '../shared/localPng';
import {createOmguiBridge} from './bridge';

test('PNG references reject URLs, traversal and ambiguous path syntax at IPC ingress', () => {
  for (const target of ['https://example.com/orbit.png', 'file:///work/orbit.png', '//example.com/orbit.png',
    '%2f%2fexample.com/orbit.png', 'C:\\outside\\orbit.png', 'C:/outside/orbit.png', '../orbit.png',
    './%2e%2e/orbit.png', 'orbit.png?query', 'orbit.png#hash', 'secret.svg', 'orbit%00.png', 'bad%.png']) {
    assert.throws(() => requests.probeSessionPng.parse(['session', target]), /Invalid local PNG reference/, target);
    assert.throws(() => requests.readSessionPng.parse(['session', target]), /Invalid local PNG reference/, target);
  }
  assert.throws(() => requests.readSessionPng.parse(['../session', 'orbit.png']), /Invalid session ID/);
  assert.throws(() => requests.readSessionPng.parse(['session', 'orbit.png', '/another-root']), /expects 2 arguments/);
  assert.equal(localPngPath('sub/my%20planet.PNG'), 'sub/my planet.PNG');
  assert.equal(localPngPath('sub/orbit%2520.png'), 'sub/orbit%20.png');
  assert.equal(localPngPath('/workspace/orbit.png'), '/workspace/orbit.png');
});

test('named failures use the authored basename without displaying an entire path or URL', () => {
  assert.equal(referenceName('/home/private/Missing%20orbit.PNG'), 'Missing orbit.PNG');
  assert.equal(referenceName('https://example.com/orbit.png?secret=42#anchor'), 'orbit.png');
  assert.equal(isPngLink('./orbit.pn%67'), true);
  assert.equal(isPngLink('./notes.txt'), false);
});

test('local PNG bytes require user activation even though a metadata probe does not', async () => {
  let active = false;
  const invoke = mock.fn(async () => null);
  const api = createOmguiBridge({invoke, sendSync: () => assert.fail('Unexpected synchronous IPC')}, () => active);
  await api.probeSessionPng('session', 'orbit.png');
  await assert.rejects(api.readSessionPng('session', 'orbit.png'), /requires a user gesture/);
  assert.equal(invoke.mock.callCount(), 1);
  active = true;
  await assert.rejects(api.readSessionPng('session', 'file:///tmp/outside.png'), /Invalid local PNG reference/);
  assert.equal(invoke.mock.callCount(), 1);
});
