import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import {parseMarkdownAst, visitMarkdownNodes} from '@astryxdesign/core/Markdown';
import {createOmguiBridge} from '../../../app/composition/bridge';
import {requests} from '../../../app/composition/ipc';
import {isRasterLink, localImagePath, referenceName} from '../shared/localImage';

test('raster references reject URLs, traversal and ambiguous path syntax at IPC ingress', () => {
  for (const target of ['https://example.com/orbit.webp', 'file:///work/orbit.jpg', '//example.com/orbit.png',
    '%2f%2fexample.com/orbit.JPEG', '../orbit.webp',
    './%2e%2e/orbit.jpg', 'orbit.png?query', 'orbit.png#hash', 'secret.svg', 'orbit%00.png', 'bad%.png']) {
    assert.throws(() => requests.probeSessionImage.parse(['session', target]), /Invalid local image reference/, target);
    assert.throws(() => requests.readSessionImage.parse(['session', target]), /Invalid local image reference/, target);
  }
  assert.throws(() => requests.readSessionImage.parse(['../session', 'orbit.webp']), /Invalid session ID/);
  assert.throws(() => requests.readSessionImage.parse(['session', 'orbit.jpeg', '/another-root']), /expects 2 arguments/);
  assert.equal(localImagePath('sub/my%20planet.JPEG', false), 'sub/my planet.JPEG');
  assert.equal(localImagePath('sub/orbit%2520.webp', false), 'sub/orbit%20.webp');
  assert.equal(localImagePath('/workspace/orbit.png', false), '/workspace/orbit.png');
});

test('Windows Markdown images and same-file links accept either drive-absolute separator', () => {
  for (const [destination, decoded] of [
    ['C:/workspace/blue%20sky.webp', 'C:/workspace/blue sky.webp'],
    [String.raw`c:\workspace\blue%20sky.webp`, String.raw`c:\workspace\blue sky.webp`],
  ]) {
    const ast = parseMarkdownAst(`![Sky](${destination})\n\n[Open sky](${destination})`);
    const images: string[] = [];
    const links: string[] = [];
    visitMarkdownNodes(ast, 'image', node => images.push(node.url));
    visitMarkdownNodes(ast, 'link', node => { if (isRasterLink(node.url)) links.push(node.url); });
    for (const targets of [images, links]) {
      assert.deepEqual(targets.map(target => localImagePath(target, true)), [decoded]);
      assert.deepEqual(targets.map(target => localImagePath(target, false)), ['disallowed']);
      for (const target of targets) {
        for (const request of [requests.probeSessionImage, requests.readSessionImage]) {
          if (process.platform === 'win32') {
            assert.deepEqual(request.parse(['session', target]), ['session', destination]);
          } else {
            assert.throws(() => request.parse(['session', target]), /Invalid local image reference/);
          }
        }
      }
    }
  }
});

test('Windows drive-absolute support does not admit other Windows path forms', () => {
  for (const target of ['C:orbit.png', String.raw`C:\work\..\orbit.png`, 'C:/work/%2e%2e/orbit.png',
    'C:/work/orbit.png:hidden.png', String.raw`\\server\share\orbit.png`, String.raw`\\.\C:\work\orbit.png`,
    String.raw`\\?\C:\work\orbit.png`, String.raw`\work\orbit.png`, String.raw`work\orbit.png`]) {
    assert.equal(localImagePath(target, true), 'disallowed', target);
    assert.throws(() => requests.probeSessionImage.parse(['session', target]), /Invalid local image reference/, target);
    assert.throws(() => requests.readSessionImage.parse(['session', target]), /Invalid local image reference/, target);
  }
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
