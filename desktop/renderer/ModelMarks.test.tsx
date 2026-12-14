import assert from 'node:assert/strict';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {modelMark} from './ModelMarks';

test('brand marks are decorative local SVGs, and OpenAI inherits the text color', () => {
  for (const brand of ['anthropic', 'openai', 'google', 'mistral'] as const) {
    const markup = renderToStaticMarkup(modelMark(brand));
    assert.match(markup, /<svg\b/, brand);
    assert.ok(markup.includes(`data-brand="${brand}"`), brand);
    assert.match(markup, /aria-hidden="true"/, brand);
    assert.doesNotMatch(markup, /<image\b|<img\b/i, brand);
    if (brand === 'openai') {
      assert.match(markup, /fill="currentColor"/);
      assert.doesNotMatch(markup, /#[0-9a-f]{3,6}/i);
    } else {
      assert.match(markup, /#[0-9a-f]{6}\b/i, brand);
    }
  }
});

test('unknown brand falls back to existing uncolored sparkle glyph', () => {
  const fallback = renderToStaticMarkup(modelMark(null));
  assert.match(fallback, /aria-hidden="true"/);
  assert.match(fallback, /stroke="currentColor"/);
  assert.doesNotMatch(fallback, /data-brand=/);
  assert.doesNotMatch(fallback, /#[0-9a-f]{3,6}/i);
});
