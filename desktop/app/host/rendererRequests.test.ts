import assert from 'node:assert/strict';
import {test} from 'node:test';
import {pathToFileURL} from 'node:url';
import {resolve} from 'node:path';
import {allowRendererRequest} from './rendererRequests';

const dir = resolve('dist/renderer');
const entry = pathToFileURL(resolve(dir, 'index.html')).href;

test('worker requests have access only to the glow entry, never other renderer scripts or frames', () => {
  const worker = new URL('composerGlow.worker.js', entry).href;
  const bundle = new URL('index.js', entry).href;
  const script = (url: string, webContentsId?: number) =>
    allowRendererRequest({resourceType: 'script', webContentsId, url}, 1, entry, dir);
  assert.ok(script(worker));
  assert.ok(!script(worker, 2));
  assert.ok(!script(bundle));
  assert.ok(!script(bundle, 2));
  assert.ok(script(bundle, 1));
  assert.ok(!script(new URL('../main.cjs', entry).href, 1));
  assert.ok(!allowRendererRequest({resourceType: 'subFrame', url: worker}, 1, entry, dir));
  assert.ok(!allowRendererRequest({resourceType: 'mainFrame', url: worker}, 1, entry, dir));
});

test('fast refresh permits only the worker and its painter on the active server for ownerless scripts', () => {
  const host = '127.0.0.1:3030';
  const url = `http://${host}/app/renderer/dev.html`;
  const composer = '/features/composer/renderer';
  const allowed = (target: string) => allowRendererRequest({resourceType: 'script', url: new URL(target, url).href}, 1, url, dir, host);
  assert.ok(allowed(`${composer}/composerGlow.worker.ts`));
  assert.ok(allowed(`${composer}/glowPainter.ts`));
  assert.ok(!allowed('bootstrap.tsx'));
  assert.ok(!allowed('/composerGlow.worker.ts'));
  assert.ok(!allowed(`http://127.0.0.1:3031${composer}/glowPainter.ts`));
});
