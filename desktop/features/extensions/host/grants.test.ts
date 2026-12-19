import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {BrowserWindow} from 'electron';
import {createOmguiBridge} from '../../../app/composition/bridge';
import type {ExtensionManifest} from '../shared/api';
import {GrantStore, type ExtensionSettingsNative} from './grants';

const local: ExtensionManifest = {manifest: 1, id: 'counter', title: 'Counter', version: '1', trust: 'local',
  enabledByDefault: false, permissions: ['storage.extension', 'sessions.read'], entry: {runtime: 'js', main: 'index.js'}, contributes: {}};
const owner = {} as BrowserWindow;

function catalog(confirm: ConstructorParameters<typeof GrantStore>[2]) {
  const writes: string[] = [];
  let approved = false;
  const native: Pick<ExtensionSettingsNative, 'extensionGrant'> = {
    async extensionGrant(_, descriptor, revision, change) {
      const manifest = JSON.parse(descriptor);
      if (change !== 'get') writes.push(change);
      if (change === 'approve' || change === 'revoke') approved = change === 'approve';
      return JSON.stringify({manifest, revision, approved, enabled: change === 'enable' || approved,
        granted: approved ? manifest.permissions : ['ui']});
    },
  };
  const store = new GrantStore(native as ExtensionSettingsNative, 'workspace', confirm, () => {});
  return {store, writes};
}

test('local enable asks once; cancellation cannot grant and revoke requires fresh approval', async () => {
  let prompts = 0;
  const {store, writes} = catalog(async () => ++prompts > 1);
  await store.register(local, 'a');
  assert.equal((await store.change(owner, local.id, 'a', 'enable')).enabled, false);
  assert.deepEqual(writes, []);
  assert.equal((await store.change(owner, local.id, 'a', 'enable')).approved, true);
  await store.change(owner, local.id, 'a', 'disable');
  await store.change(owner, local.id, 'a', 'enable');
  assert.equal(prompts, 2);
  await store.change(owner, local.id, 'a', 'revoke');
  await store.change(owner, local.id, 'a', 'enable');
  assert.equal(prompts, 3);
  assert.deepEqual(writes, ['approve', 'disable', 'enable', 'revoke', 'approve']);
});

test('imported enable does not escalate; replacing the source during a dialog invalidates approval', async () => {
  const imported = {...local, trust: 'imported' as const};
  const {store, writes} = catalog(async () => {
    await store.register(imported, 'new');
    return true;
  });
  await store.register(imported, 'old');
  await store.change(owner, imported.id, 'old', 'enable');
  await assert.rejects(store.change(owner, imported.id, 'old', 'approve'), /changed/);
  await assert.rejects(store.change(owner, imported.id, 'old', 'approve'), /changed/);
  assert.deepEqual(writes, ['enable']);
  store.unregister(imported.id);
  await assert.rejects(store.get(imported.id), /Unknown/);
});

test('extension changes and frame requests require activation, not borrowed gestures or renderer grants', async () => {
  let active = false;
  const api = createOmguiBridge({invoke: async () => assert.fail('unexpected IPC'), sendSync: () => assert.fail()}, () => active, () => true);
  await assert.rejects(api.extensionChange('counter', 'a', 'approve'), /gesture/);
  await assert.rejects(api.extensionFrameAction('counter', 'counter.run', '{}'), /gesture/);
  active = true;
  await assert.rejects(Reflect.apply(api.extensionChange, undefined, ['counter', 'a', {trust: 'bundled'}]), /Invalid extension/);
  await assert.rejects(api.extensionFrameAction('counter', 'counter.run', '{}'), /Undeclared/);
});
