import assert from 'node:assert/strict';
import {test} from 'node:test';
import {renderToStaticMarkup} from 'react-dom/server';
import {modelMark} from './ModelMarks';

test('renders decorative local brand marks with brand colors and monochrome light/dark OpenAI mark', () => {
  const anthropic = renderToStaticMarkup(modelMark('anthropic'));
  assert.match(anthropic, /data-brand="anthropic"/);
  assert.match(anthropic, /aria-hidden="true"/);
  assert.match(anthropic, /#D97757/);
  assert.doesNotMatch(anthropic, /https?:|<image/i);

  const openai = renderToStaticMarkup(modelMark('openai'));
  assert.match(openai, /data-brand="openai"/);
  assert.match(openai, /aria-hidden="true"/);
  assert.match(openai, /fill="currentColor"/);
  assert.doesNotMatch(openai, /#[0-9a-f]{3,6}/i);

  const google = renderToStaticMarkup(modelMark('google'));
  assert.match(google, /data-brand="google"/);
  for (const color of ['#4285F4', '#34A853', '#FBBC05', '#EB4335']) {
    assert.ok(google.includes(color), `Expected Google color ${color}`);
  }

  const mistral = renderToStaticMarkup(modelMark('mistral'));
  assert.match(mistral, /data-brand="mistral"/);
  for (const color of ['gold', '#FFAF00', '#FF8205', '#FA500F', '#E10500']) {
    assert.ok(mistral.includes(color), `Expected Mistral color ${color}`);
  }
});

test('unknown brand falls back to existing uncolored sparkle glyph', () => {
  const fallback = renderToStaticMarkup(modelMark(null));
  assert.match(fallback, /aria-hidden="true"/);
  assert.match(fallback, /data-color="secondary"/);
  assert.doesNotMatch(fallback, /data-brand=/);
  assert.doesNotMatch(fallback, /#[0-9a-f]{3,6}/i);
});
