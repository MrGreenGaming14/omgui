import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {LayoutState, Pane, Tile} from '../shared/layout';
import {buildButtonContext, shownTileIds} from './buttonContext';

function pane(id: string, tabs: Tile[], active: Tile): Pane {
  return {type: 'pane', id, tabs, active};
}

const layout: LayoutState = {
  root: {
    type: 'split', id: 'split', axis: 'row', ratio: 0.5,
    first: pane('a', ['chat', 'files'], 'files'),
    second: pane('b', ['terminal', 'notes'], 'notes'),
  },
  focus: 'a',
  locked: false,
  maximized: null,
};

test('button context exposes visible tiles and draft text, not an inferred shell folder', () => {
  assert.deepEqual(shownTileIds(undefined), []);
  assert.deepEqual(shownTileIds(layout), ['files', 'notes']);
  const context = buildButtonContext({
    session: 'local-session', busy: true, profile: 'work', theme: 'dark',
    project: '/tmp/other-project', draft: 'Review /work/repo',
    layout: {...layout, focus: 'b', maximized: 'b'},
  });
  assert.deepEqual(context.tiles, ['notes']);
  assert.equal(context.project, '/tmp/other-project');
  assert.equal(context.draft, 'Review /work/repo');
  assert.equal(context.cwd, '');
});
