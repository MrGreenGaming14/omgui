import assert from 'node:assert/strict';
import {test} from 'node:test';
import {type PreviewReveal, updatePreviewReveal} from './toolPreviewModel';

const prefixes = (reveal: PreviewReveal) =>
  (reveal.steps ?? [reveal.end]).map(end => reveal.text.slice(0, end));

test('a batch reveals words and punctuation within lines, keeping whitespace and Unicode intact', () => {
  const reveal = updatePreviewReveal(undefined, '  café: 🚀\r\n\tready', true);
  assert.deepEqual(prefixes(reveal), ['  café', '  café: ', '  café: 🚀\r\n\t', '  café: 🚀\r\n\tready']);
});

test('a newer append absorbs queued tokens without rolling the preview back', () => {
  const first = updatePreviewReveal(undefined, 'checking pump now', true);
  assert.equal(first.text.slice(0, first.end), 'checking ');
  const appended = updatePreviewReveal(first, 'checking pump now\nall good', true);
  assert.deepEqual(prefixes(appended), ['checking pump ', 'checking pump now\n', 'checking pump now\nall ', 'checking pump now\nall good']);
});

test('a replacement or truncation clears queued text even if the visible prefix is unchanged', () => {
  const first = updatePreviewReveal(undefined, 'checking pump now', true);
  for (const text of ['checking valves instead', 'checking pump']) {
    assert.deepEqual(prefixes(updatePreviewReveal(first, text, true)), [text]);
  }
});

test('completion or reduced motion exposes all pending text immediately and does not replay it', () => {
  const text = 'checking pump now';
  const active = updatePreviewReveal(undefined, text, true);
  const full = updatePreviewReveal(active, text, false);
  assert.deepEqual(prefixes(full), [text]);
  assert.deepEqual(prefixes(updatePreviewReveal(undefined, text, false)), [text]);
  assert.deepEqual(prefixes(updatePreviewReveal(full, text, true)), [text]);
  assert.deepEqual(prefixes(updatePreviewReveal(active, `${text}\nready`, false)), [`${text}\nready`]);
});

test('bursts catch up at token boundaries without losing the latest output', () => {
  const first = updatePreviewReveal(undefined, 'ready\n', true);
  const text = `${first.text}${'more '.repeat(80)}done`;
  const frames = prefixes(updatePreviewReveal(first, text, true));
  assert.equal(frames[0], 'ready\nmore ');
  assert.equal(frames.at(-1), text);
  assert.ok(frames.length < 12);
  assert.ok(frames.slice(0, -1).every(frame => frame.endsWith('more ')));

  const burst = `${text}\n${'data\n'.repeat(300)}`;
  assert.deepEqual(prefixes(updatePreviewReveal(first, burst, true)), [burst]);
});
