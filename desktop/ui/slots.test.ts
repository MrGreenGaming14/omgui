import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createElement} from 'react';
import {renderToStaticMarkup} from 'react-dom/server';
import {useSlots} from './slots/preferences';

test('a separate React root reports its missing workspace provider', () => {
  function Panel() {
    const {ThemeAppearance} = useSlots();
    return createElement(ThemeAppearance);
  }
  assert.throws(() => renderToStaticMarkup(createElement(Panel)), /WorkspaceSlots provider/);
});
