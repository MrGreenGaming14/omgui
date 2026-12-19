import assert from 'node:assert/strict';
import {test} from 'node:test';
import {
  ExtensionRegistry, rpcResult, type Capability, type Contributions, type ExtensionManifest, type ExtensionRpcParams,
  type ExtensionTile, type ExtensionTrust, type GatedAction, type HostRpcParams, type RpcRequest, type RpcResponse,
} from './api';

const panels: ExtensionTile[] = [{id: 'sample.panel', title: 'Panel', view: {kind: 'tree', entry: 'panel'}}];
const gate: GatedAction = {action: 'sample.save', tiles: ['sample.panel'], surfaces: ['chat']};
function fixture(contributes: Contributions, trust: ExtensionTrust = 'local'): ExtensionManifest {
  return {manifest: 1, id: 'sample', title: 'Sample', version: '1.0.0', trust, enabledByDefault: true,
    entry: {runtime: 'js', main: 'index.js'}, permissions: [], contributes};
}

test('disabling retains the tile identity but revokes notices and both gesture paths', () => {
  const registry = new ExtensionRegistry();
  registry.register(fixture({tiles: panels, notices: [{role: 'sample', label: 'Sample event'}], gatedActions: [gate]}), ['chat']);
  assert.equal(registry.notice('sample')?.('payload'), 'Sample event');
  assert.equal(registry.notice('constructor'), undefined);
  assert.equal(registry.allowsDetachedGesture('sample.panel', gate.action), true);
  assert.equal(registry.allowsDetachedGesture('chat', gate.action), true);
  assert.equal(registry.allowsDetachedGesture('decisions', gate.action), false);
  assert.throws(() => registry.requireGesture('other', gate.action, () => true), /gesture/);
  assert.throws(() => registry.requireGesture('sample', 'other', () => true), /gesture/);
  assert.throws(() => registry.requireGesture('sample', gate.action, () => false), /gesture/);
  registry.setEnabled('sample', false);
  assert.equal(registry.tile('sample.panel')?.tile.title, 'Panel');
  assert.equal(registry.notice('sample'), undefined);
  assert.equal(registry.allowsDetachedGesture('chat', gate.action), false);
  assert.throws(() => registry.requireGesture('sample', gate.action, () => true), /gesture/);
  registry.setEnabled('sample', true);
  assert.equal(registry.allowsDetachedGesture('chat', gate.action), true);
});

test('reject invalid contributions atomically and reserve privileged views for their trust tiers', () => {
  const registry = new ExtensionRegistry();
  const frame: ExtensionTile = {...panels[0], view: {kind: 'frame', entry: 'index.html'}};
  for (const trust of ['imported', 'local'] as const) {
    assert.throws(() => registry.register(fixture({tiles: [frame]}, trust), []), /trust/);
  }
  assert.throws(() => registry.register(fixture({tiles: [{...frame, view: {kind: 'builtin', entry: 'code'}}]}, 'trusted'), []), /bundled/);
  assert.throws(() => registry.register(fixture({tiles: [...panels, ...panels]}), []), /duplicate/);
  assert.throws(() => registry.register(fixture({tiles: panels}), ['sample.panel']), /Reserved/);
  assert.throws(() => registry.register(fixture({tiles: panels, gatedActions: [{...gate, tiles: ['other.panel']}]}), ['chat']), /gated/);
  assert.throws(() => registry.register(fixture({tiles: panels, notices: [{role: 'assistant', label: 'Spoof'}]}), []), /notice/);
  assert.equal(registry.tile('sample.panel'), undefined);
  registry.register(fixture({tiles: [frame]}, 'trusted'), []);
  assert.equal(registry.tile('sample.panel')?.tile.view.kind, 'frame');
  assert.throws(() => registry.register(fixture({}), []), /duplicate/);
});

test('a stale RPC result cannot settle a different call in either direction', () => {
  const grants: Capability[] = ['sessions.read'];
  const initialize: RpcRequest<ExtensionRpcParams> = {jsonrpc: '2.0', id: 1, method: 'initialize',
    params: {protocol: 1, manifest: fixture({}), grants, settings: {}}};
  const read: RpcRequest<HostRpcParams> = {jsonrpc: '2.0', id: 2, method: 'sessions.read', params: {session: 's'}};
  const response: RpcResponse = {jsonrpc: '2.0', id: 1, result: null};
  assert.equal(rpcResult(initialize, response), null);
  assert.throws(() => rpcResult(read, response), /Mismatched/);
  assert.throws(() => rpcResult(read, {jsonrpc: '2.0', id: 2, error: {code: -32000, message: 'denied'}}), /denied/);
});
