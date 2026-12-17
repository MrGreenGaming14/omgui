import assert from 'node:assert/strict';
import {test} from 'node:test';
import {buildButtonContext} from './buttonContext';

test('button context carries untrusted workspace values but never a renderer shell folder', () => {
  assert.deepEqual(buildButtonContext({
    session: 'local-session',
    busy: true,
    project: 'Work',
    profile: 'work',
    theme: 'dark',
    tiles: ['files', 'notes'],
    draft: 'hello',
  }), {
    session: 'local-session',
    busy: true,
    project: 'Work',
    cwd: '',
    profile: 'work',
    theme: 'dark',
    tiles: ['files', 'notes'],
    draft: 'hello',
  });
});
