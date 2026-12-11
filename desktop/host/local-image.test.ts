import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import {requests} from '../shared/ipc';
import {isRasterLink, localImagePath, referenceName} from '../shared/localImage';
import {createOmguiBridge} from './bridge';

test('raster references reject URLs, traversal and ambiguous path syntax at IPC ingress', () => {
  for (const target of ['https://example.com/orbit.webp', 'file:///work/orbit.jpg', '//example.com/orbit.png',
    '%2f%2fexample.com/orbit.JPEG', 'C:\\outside\\orbit.png', 'C:/outside/orbit.png', '../orbit.webp',
    './%2e%2e/orbit.jpg', 'orbit.png?query', 'orbit.png#hash', 'secret.svg', 'orbit%00.png', 'bad%.png']) {
    assert.throws(() => requests.probeSessionImage.parse(['session', target]), /Invalid local image reference/, target);
    assert.throws(() => requests.readSessionImage.parse(['session', target]), /Invalid local image reference/, target);
  }
  assert.throws(() => requests.readSessionImage.parse(['../session', 'orbit.webp']), /Invalid session ID/);
  assert.throws(() => requests.readSessionImage.parse(['session', 'orbit.jpeg', '/another-root']), /expects 2 arguments/);
  assert.equal(localImagePath('sub/my%20planet.JPEG'), 'sub/my planet.JPEG');
  assert.equal(localImagePath('sub/orbit%2520.webp'), 'sub/orbit%20.webp');
  assert.equal(localImagePath('/workspace/orbit.png'), '/workspace/orbit.png');
});

test('named failures use the authored basename without displaying an entire path or URL', () => {
  assert.equal(referenceName('/home/private/Missing%20orbit.PNG'), 'Missing orbit.PNG');
  assert.equal(referenceName('https://example.com/orbit.png?secret=42#anchor'), 'orbit.png');
  assert.equal(isRasterLink('./orbit.pn%67'), true);
  assert.equal(isRasterLink('./orbit.JPEG'), true);
  assert.equal(isRasterLink('./notes.txt'), false);
});

test('a local raster read requires user activation; a metadata probe does not', async () => {
  let active = false;
  const invoke = mock.fn(async () => null);
  const api = createOmguiBridge({invoke, sendSync: () => assert.fail('Unexpected synchronous IPC')}, () => active);
  await api.probeSessionImage('session', 'orbit.webp');
  await assert.rejects(api.readSessionImage('session', 'orbit.webp'), /requires a user gesture/);
  assert.equal(invoke.mock.callCount(), 1);
  active = true;
  await assert.rejects(api.readSessionImage('session', 'file:///tmp/outside.jpeg'), /Invalid local image reference/);
  assert.equal(invoke.mock.callCount(), 1);
});
