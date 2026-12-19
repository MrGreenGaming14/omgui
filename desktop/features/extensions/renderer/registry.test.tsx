import assert from 'node:assert/strict';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {ExtensionRegistry} from '../shared/api';
import {extensionRenderers} from './registry';

test('slot order follows registration, toggles do not reorder contributions, and empty state renders once', () => {
  const registry = new ExtensionRegistry();
  const extensions = ['second', 'first'].map(id => {
    const name = id + '.banner';
    registry.register({id, manifest: 1, title: id, version: '1', trust: 'bundled', enabledByDefault: true,
      entry: {runtime: 'native', main: id}, permissions: [],
      contributes: {slots: [{slot: 'chat.reviewBanner', id: name}], notices: [{role: id, label: 'Default'}]}}, []);
    return {id, notices: {[id]: (text: string) => id + ': ' + text},
      slots: {[name]: ({sessionId}: {sessionId: string}) => id + ':' + sessionId}};
  });
  const {ExtensionSlot} = extensionRenderers(extensions, registry);
  const render = () => renderToStaticMarkup(<ExtensionSlot slot="chat.reviewBanner" sessionId="s" empty="nothing" />);
  assert.equal(render(), 'second:sfirst:s');
  assert.equal(registry.notice('second')?.('hello'), 'second: hello');
  registry.setEnabled('second', false);
  assert.equal(registry.notice('second'), undefined);
  assert.equal(render(), 'first:s');
  registry.setEnabled('second', true);
  assert.equal(render(), 'second:sfirst:s');
  registry.setEnabled('first', false);
  registry.setEnabled('second', false);
  assert.equal(render(), 'nothing');
});
