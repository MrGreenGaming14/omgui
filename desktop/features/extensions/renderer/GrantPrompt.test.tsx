import assert from 'node:assert/strict';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import type {ExtensionState} from '../shared/api';
import {GrantPrompt} from './GrantPrompt';

test('permission review distinguishes implicit storage, escalation and revocation', () => {
  const state: ExtensionState = {
    manifest: {manifest: 1, id: 'counter', title: 'Counter', version: '1', enabledByDefault: true, trust: 'imported',
      permissions: ['storage.extension', 'sessions.read'], contributes: {}, entry: {runtime: 'js', main: 'index.js'}},
    revision: 'a', enabled: true, approved: false, granted: ['ui', 'storage.extension'],
  };
  const render = () => renderToStaticMarkup(<GrantPrompt state={state} onGrant={assert.fail} onRevoke={assert.fail} />);
  const pending = render();
  assert.match(pending, /Allowed: ui, storage.extension/);
  assert.match(pending, /Requested: sessions.read/);
  assert.match(pending, /Review permissions/);
  assert.doesNotMatch(pending, /Revoke/);
  state.approved = true;
  state.granted.push('sessions.read');
  assert.match(render(), /Revoke permissions/);
  state.manifest.trust = 'local';
  assert.match(render(), /Revoke and disable/);
  state.manifest.trust = 'bundled';
  assert.doesNotMatch(render(), /Revoke|Review permissions/);
});
