import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
import {ExtensionRegistry, type ExtensionManifest} from '../shared/api';
import {frameEntry, frameResponse} from './frames';

const fixture = new URL('../shared/fixtures/sketch/', import.meta.url);
const manifest: ExtensionManifest = JSON.parse(readFileSync(new URL('extension.json', fixture), 'utf8'));

test('only an enabled trusted owner may load its exact declared frame entry', () => {
  const registry = new ExtensionRegistry();
  const owner = {...manifest};
  registry.register(owner, []);
  const url = 'omgui-frame://sketch/sketch.js';
  assert.deepEqual(frameEntry(url, registry), {id: 'sketch', entry: 'sketch.js'});
  for (const other of [url + '?probe', url + '#hash', url + '/..', 'omgui-frame://sketch/extension.json',
    'omgui-frame://other/sketch.js', 'omgui-frame://sketch/../sketch.js', 'https://sketch/sketch.js']) {
    assert.equal(frameEntry(other, registry), undefined);
  }
  registry.setEnabled('sketch', false);
  assert.equal(frameEntry(url, registry), undefined);
  registry.setEnabled('sketch', true);
  for (const trust of ['local', 'imported'] as const) {
    owner.trust = trust;
    assert.equal(frameEntry(url, registry), undefined);
  }
});

test('each frame is an opaque, offline document with fresh nonce-scoped scripts and style', async () => {
  const source = readFileSync(new URL('sketch.js', fixture), 'utf8');
  const response = frameResponse(source, 'file:///renderer/index.html');
  const policy = response.headers.get('content-security-policy')!;
  const nonce = /script-src 'nonce-([^']+)'/.exec(policy)?.[1];
  assert.ok(nonce);
  const directives = policy.split('; ');
  for (const rule of ["default-src 'none'", "connect-src 'none'", "frame-src 'none'", "form-action 'none'", "base-uri 'none'",
    'sandbox allow-scripts', 'frame-ancestors file:', `script-src 'nonce-${nonce}'`, `style-src 'nonce-${nonce}'`]) {
    assert.ok(directives.includes(rule), rule);
  }
  const html = await response.text();
  assert.ok(html.includes(`<script nonce="${nonce}">${source}</script>`));
  assert.ok(!frameResponse(source, 'file:///renderer/index.html').headers.get('content-security-policy')!.includes(nonce));
  assert.match(frameResponse(source, 'http://127.0.0.1:1234/app').headers.get('content-security-policy')!, /frame-ancestors http:\/\/127\.0\.0\.1:1234;/);
});
