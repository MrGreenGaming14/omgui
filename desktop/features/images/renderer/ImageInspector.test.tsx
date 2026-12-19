import assert from 'node:assert/strict';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {ChatImage} from './ImageInspector';

test('sent images expose the attachment name without opening the inspector', () => {
  const html = renderToStaticMarkup(<ChatImage session="chat" imageKey="opaque-key" name="Photo & Map" />);
  assert.match(html, /<canvas[^>]*aria-label="Photo &amp; Map"/);
  assert.doesNotMatch(html, /opaque-key|role="dialog"/);
});
