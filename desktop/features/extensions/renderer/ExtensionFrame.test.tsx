import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {ExtensionRegistry, type ExtensionManifest} from '../shared/api';
import {dispatchFrameMessage, ExtensionFrame} from './ExtensionFrame';

function fixture() {
  const registry = new ExtensionRegistry();
  const manifest: ExtensionManifest = JSON.parse(readFileSync(new URL('../shared/fixtures/sketch/extension.json', import.meta.url), 'utf8'));
  registry.register(manifest, []);
  return {manifest, registry};
}

const tile = 'sketch.panel';
const action = 'sketch.clear';

test('frames have only script privilege, and cannot mount after disable, trust downgrade or on web', () => {
  const {registry, manifest} = fixture();
  const render = () => renderToStaticMarkup(<ExtensionFrame tile={tile} registry={registry} />);
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const omgui = {host: 'desktop'};
  Object.defineProperty(globalThis, 'window', {value: {omgui}, configurable: true});
  try {
    const html = render();
    assert.match(html, /sandbox="allow-scripts"/);
    assert.match(html, /src="omgui-frame:\/\/sketch\/sketch.js"/);
    omgui.host = 'browser';
    assert.equal(render(), '');
    omgui.host = 'desktop';
    registry.setEnabled(manifest.id, false);
    assert.equal(render(), '');
    registry.setEnabled(manifest.id, true);
    for (const trust of ['local', 'imported'] as const) {
      manifest.trust = trust;
      assert.equal(render(), '');
    }
  } finally {
    if (previous) Object.defineProperty(globalThis, 'window', previous);
    else Reflect.deleteProperty(globalThis, 'window');
  }
});

test('only opaque same-frame declared actions reach the broker; gesture cannot be supplied over postMessage', async () => {
  const {registry} = fixture();
  const source = {} as Window;
  const calls: string[][] = [];
  const client = {async extensionFrameAction(...args: string[]) { calls.push(args); return 'cleared'; }};
  const params = {tile, action, payload: {index: 1}};
  const data = {jsonrpc: '2.0', method: 'ui/action', id: 7, params};
  const send = (override: Partial<MessageEvent> = {}) => dispatchFrameMessage(
    {source, origin: 'null', data, ...override} as MessageEvent, source, tile, registry, client);
  assert.equal(await send({source: null}), undefined);
  assert.equal(await send({origin: 'https://other'}), undefined);
  assert.equal(await send({data: {...data, method: 'exec.request'}}), undefined);
  for (const change of [{gesture: true}, {tile: 'other'}, {action: 'sketch.save'}, {payload: 'x'.repeat(65537)}]) {
    assert.ok((await send({data: {...data, params: {...params, ...change}}}))?.error);
  }
  assert.deepEqual(await send(), {jsonrpc: '2.0', id: 7, result: 'cleared'});
  registry.setEnabled('sketch', false);
  assert.ok((await send())?.error);
  assert.deepEqual(calls, [[tile, action, '{"index":1}']]);
});
