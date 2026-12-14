import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import {parseMarkdownAst, visitMarkdownNodes} from '@astryxdesign/core/Markdown';
import {requests} from '../shared/ipc';
import {isRasterLink, localImagePath, referenceName} from '../shared/localImage';
import {createOmguiBridge} from './bridge';

test('raster references reject URLs, traversal and ambiguous path syntax at IPC ingress', () => {
  for (const target of ['https://example.com/orbit.webp', 'file:///work/orbit.jpg', '//example.com/orbit.png',
    '%2f%2fexample.com/orbit.JPEG', '../orbit.webp',
    './%2e%2e/orbit.jpg', 'orbit.png?query', 'orbit.png#hash', 'secret.svg', 'orbit%00.png', 'bad%.png']) {
    assert.throws(() => requests.probeSessionImage.parse(['session', target]), /Invalid local image reference/, target);
  }
  assert.throws(() => requests.readSessionImage.parse(['session', '../orbit.webp']), /Invalid local image reference/);
  assert.throws(() => requests.readSessionImage.parse(['../session', 'orbit.webp']), /Invalid session ID/);
  assert.throws(() => requests.readSessionImage.parse(['session', 'orbit.jpeg', '/another-root']), /expects 2 arguments/);
  assert.equal(localImagePath('sub/my%20planet.JPEG', false), 'sub/my planet.JPEG');
  assert.equal(localImagePath('sub/orbit%2520.webp', false), 'sub/orbit%20.webp');
  assert.equal(localImagePath('/workspace/orbit.png', false), '/workspace/orbit.png');
});

test('Windows Markdown images and raster links accept either drive-absolute separator', () => {
  const image = 'C:/workspace/blue%20sky.webp';
  const link = String.raw`c:\workspace\red%20sky.webp`;
  const ast = parseMarkdownAst(`![Blue sky](${image})\n\n[Open red sky](${link})`);
  const images: string[] = [];
  const links: string[] = [];
  visitMarkdownNodes(ast, 'image', node => images.push(node.url));
  visitMarkdownNodes(ast, 'link', node => { if (isRasterLink(node.url)) links.push(node.url); });
  assert.deepEqual(images.map(target => localImagePath(target, true)), ['C:/workspace/blue sky.webp']);
  assert.deepEqual(links.map(target => localImagePath(target, true)), [String.raw`c:\workspace\red sky.webp`]);
  const args = ['session', links[0]];
  if (process.platform === 'win32') {
    assert.deepEqual(requests.probeSessionImage.parse(args), ['session', link]);
  } else {
    assert.throws(() => requests.probeSessionImage.parse(args), /Invalid local image reference/);
  }
});

test('Windows drive-absolute support does not admit other Windows path forms', () => {
  for (const target of ['C:orbit.png', String.raw`C:\work\..\orbit.png`, 'C:/work/%2e%2e/orbit.png',
    'C:/work/orbit.png:hidden.png', String.raw`\\server\share\orbit.png`, String.raw`\\.\C:\work\orbit.png`,
    String.raw`\\?\C:\work\orbit.png`, String.raw`\work\orbit.png`, String.raw`work\orbit.png`]) {
    assert.equal(localImagePath(target, true), 'disallowed', target);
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
  const invoke = mock.fn(async (..._args: unknown[]) => null);
  const api = createOmguiBridge({invoke, sendSync: () => assert.fail('Unexpected synchronous IPC')}, () => active);
  await api.probeSessionImage('session', 'orbit.webp');
  await assert.rejects(api.readSessionImage('session', 'orbit.webp'), /requires a user gesture/);
  active = true;
  await api.readSessionImage('session', 'orbit.webp');
  assert.deepEqual(invoke.mock.calls.map(entry => entry.arguments), [
    ['omgui:probeSessionImage', 'session', 'orbit.webp'],
    ['omgui:readSessionImage', 'session', 'orbit.webp'],
  ]);
});
