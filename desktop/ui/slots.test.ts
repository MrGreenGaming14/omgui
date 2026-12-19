import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createElement} from 'react';
import {renderToStaticMarkup} from 'react-dom/server';
import {createSlots, type SharedSlots} from './slots';

const {useSlots} = createSlots<Pick<SharedSlots, 'Elapsed'>>();

test('a separate React root reports its missing workspace provider', () => {
  function Panel() {
    const {Elapsed} = useSlots();
    return createElement(Elapsed, {startedAt: 0});
  }
  assert.throws(() => renderToStaticMarkup(createElement(Panel)), /WorkspaceSlots provider/);
});
