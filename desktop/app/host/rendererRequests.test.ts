import assert from 'node:assert/strict';
import {test} from 'node:test';
import {pathToFileURL} from 'node:url';
import {resolve} from 'node:path';
import {allowRendererRequest, createRendererContentRegistry} from './rendererRequests';

const detached = {url: 'about:blank', allowsResource: (type: string) => ['stylesheet', 'font', 'image'].includes(type)};
const dir = resolve('dist/renderer');
const entry = pathToFileURL(resolve(dir, 'index.html')).href;
const asset = (name: string) => new URL(name, entry).href;

const allow = (
  url: string,
  resourceType: Parameters<typeof allowRendererRequest>[0]['resourceType'],
  role: Parameters<typeof allowRendererRequest>[1],
  webContentsId?: number,
  expectedURL = entry,
  rendererDir = dir,
  devHost?: string,
) => allowRendererRequest({url, resourceType, webContentsId}, role, expectedURL, rendererDir, detached, devHost);

test('classifies main and detached contents and releases them on close', () => {
  const registry = createRendererContentRegistry();
  assert.equal(registry.role(1), undefined);
  assert.equal(registry.role(undefined), undefined);
  registry.classify(1, 'main');
  registry.classify(2, 'detached');
  assert.equal(registry.role(1), 'main');
  assert.equal(registry.role(2), 'detached');
  assert.equal(registry.role(3), undefined);
  assert.throws(() => registry.classify(0, 'main'), /Invalid web contents ID/);
  assert.throws(() => registry.classify(1.5, 'detached'), /Invalid web contents ID/);
  registry.release(1);
  assert.equal(registry.role(1), undefined);
  assert.equal(registry.role(2), 'detached');
});

test('worker requests have access only to the bundled worker entries, never other renderer scripts or frames', () => {
  const worker = asset('composerGlow.worker.js');
  assert.ok(allow(asset('tile-host.worker.js'), 'script', undefined));
  assert.ok(!allow(asset('tile-host.worker.js'), 'script', 'detached', 2));
  assert.ok(!allow(asset('tile-host.worker.js?other'), 'script', undefined));
  const bundle = asset('index.js');
  assert.ok(allow(worker, 'script', undefined, undefined));
  assert.ok(!allow(worker, 'script', undefined, 2));
  assert.ok(!allow(worker, 'script', undefined, 1));
  assert.ok(allow(worker, 'script', 'main', 1));
  assert.ok(!allow(worker, 'script', 'detached', 2));
  assert.ok(!allow(bundle, 'script', undefined, undefined));
  assert.ok(!allow(bundle, 'script', undefined, 2));
  assert.ok(allow(bundle, 'script', 'main', 1));
  assert.ok(!allow(bundle, 'script', 'detached', 2));
  assert.ok(!allow(asset('../main.cjs'), 'script', 'main', 1));
  assert.ok(!allow(worker, 'subFrame', 'main', 1));
  assert.ok(!allow(worker, 'mainFrame', 'main', 1));
});

test('unclassified contents are denied all renderer and frame requests', () => {
  const css = asset('assets/app.css');
  const font = asset('assets/font.woff2');
  const image = asset('assets/icon.png');
  for (const type of ['stylesheet', 'font', 'image', 'script', 'xhr', 'other', 'media', 'object', 'webSocket'] as const) {
    assert.ok(!allow(css, type, undefined, 9), type);
    assert.ok(!allow(css, type, undefined, undefined), type);
  }
  assert.ok(!allow(entry, 'mainFrame', undefined, 9));
  assert.ok(allow(entry, 'mainFrame', undefined, undefined));
  assert.ok(!allow(asset('index.html?view=history'), 'mainFrame', undefined, undefined));
  assert.ok(!allow('about:blank', 'mainFrame', undefined, 9));
  assert.ok(!allow(css, 'stylesheet', undefined, undefined));
  assert.ok(!allow(font, 'font', undefined, undefined));
  assert.ok(!allow(image, 'image', undefined, undefined));
});

test('main contents allow approved renderer assets but deny navigation and unexpected resource types', () => {
  const css = asset('assets/app.css');
  const font = asset('assets/font.woff2');
  const image = asset('assets/icon.png');
  assert.ok(allow(entry, 'mainFrame', 'main', 1));
  assert.ok(!allow(asset('index.html?view=history'), 'mainFrame', 'main', 1));
  assert.ok(!allow(asset('index.html'), 'mainFrame', 'detached', 2));
  assert.ok(!allow('about:blank', 'mainFrame', 'main', 1));
  assert.ok(allow(css, 'stylesheet', 'main', 1));
  assert.ok(allow(font, 'font', 'main', 1));
  assert.ok(allow(image, 'image', 'main', 1));
  assert.ok(allow('data:image/png;base64,AAAA', 'image', 'main', 1));
  assert.ok(allow('data:font/woff2;base64,AAAA', 'font', 'main', 1));
  assert.ok(!allow('data:text/css,body{}', 'stylesheet', 'main', 1));
  assert.ok(!allow(asset('../main.cjs'), 'image', 'main', 1));
  for (const type of ['subFrame', 'xhr', 'webSocket', 'object', 'ping'] as const) {
    assert.ok(!allow(css, type, 'main', 1), type);
  }
});

test('detached contents allow only about:blank frames and approved styles, fonts and images', () => {
  const css = asset('assets/app.css');
  const font = asset('assets/font.woff2');
  const image = asset('assets/icon.png');
  assert.ok(allow('about:blank', 'mainFrame', 'detached', 2));
  assert.ok(!allow(`${entry}#fragment`, 'mainFrame', 'detached', 2));
  assert.ok(allow(css, 'stylesheet', 'detached', 2));
  assert.ok(allow(font, 'font', 'detached', 2));
  assert.ok(allow(image, 'image', 'detached', 2));
  assert.ok(allow('data:image/png;base64,AAAA', 'image', 'detached', 2));
  assert.ok(allow('data:font/woff2;base64,AAAA', 'font', 'detached', 2));
  assert.ok(!allow('data:text/css,body{}', 'stylesheet', 'detached', 2));
  assert.ok(!allow(asset('../main.cjs'), 'image', 'detached', 2));
  assert.ok(!allow(asset('../main.cjs'), 'stylesheet', 'detached', 2));
  for (const type of ['script', 'subFrame', 'xhr', 'other', 'webSocket', 'media', 'object', 'ping'] as const) {
    assert.ok(!allow(css, type, 'detached', 2), type);
  }
});

test('development mode keeps approved assets and tiles working while restricting each content role', () => {
  const host = '127.0.0.1:3030';
  const devURL = `http://${host}/app/renderer/dev.html`;
  const devAllow = (
    url: string,
    resourceType: Parameters<typeof allowRendererRequest>[0]['resourceType'],
    role: Parameters<typeof allowRendererRequest>[1],
    webContentsId?: number,
  ) => allow(url, resourceType, role, webContentsId, devURL, dir, host);
  const composer = `http://${host}/features/composer/renderer`;
  const css = `http://${host}/features/theme/renderer/theme.css`;
  const font = `http://${host}/node_modules/font.woff2`;
  const image = `http://${host}/app/icon.png`;
  assert.ok(devAllow(devURL, 'mainFrame', 'main', 1));
  assert.ok(devAllow(`http://${host}/app/renderer/bootstrap.tsx`, 'script', 'main', 1));
  assert.ok(devAllow(`ws://${host}/`, 'webSocket', 'main', 1));
  assert.ok(devAllow(`${composer}/composerGlow.worker.ts`, 'script', undefined, undefined));
  assert.ok(devAllow(`${composer}/glowPainter.ts`, 'other', undefined, undefined));
  assert.ok(!devAllow(`http://${host}/app/renderer/bootstrap.tsx`, 'script', undefined, undefined));
  assert.ok(!devAllow(`${composer}/composerGlow.worker.ts`, 'script', undefined, 2));
  assert.ok(devAllow(css, 'stylesheet', 'detached', 2));
  assert.ok(devAllow(font, 'font', 'detached', 2));
  assert.ok(devAllow(image, 'image', 'detached', 2));
  assert.ok(devAllow('data:image/png;base64,AAAA', 'image', 'detached', 2));
  assert.ok(!devAllow(`http://${host}/app/renderer/bootstrap.tsx`, 'script', 'detached', 2));
  assert.ok(!devAllow(css, 'xhr', 'detached', 2));
  assert.ok(!devAllow(`ws://${host}/`, 'webSocket', 'detached', 2));
  assert.ok(!devAllow(css, 'stylesheet', undefined, undefined));
  assert.ok(!devAllow(css, 'stylesheet', undefined, 2));
  assert.ok(!devAllow('http://127.0.0.1:3031/features/theme/renderer/theme.css', 'stylesheet', 'detached', 2));
  assert.ok(!devAllow('http://127.0.0.1:3030.evil/features/theme/renderer/theme.css', 'stylesheet', 'detached', 2));
  assert.ok(!devAllow(`http://user@${host}/features/theme/renderer/theme.css`, 'stylesheet', 'detached', 2));
});
