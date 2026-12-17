import assert from 'node:assert/strict';
import {test} from 'node:test';
import {filePreviewLineCounts, previewFollowPosition, type PreviewReveal, updatePreviewReveal} from './toolPreviewModel';

test('a delayed scroll event after another streamed row keeps following until the reader scrolls up', () => {
  const viewport = {scrollTop: 200, scrollHeight: 320, clientHeight: 100};
  const tail = previewFollowPosition(200, viewport);
  assert.equal(tail, 200);
  viewport.scrollTop = 150;
  const paused = previewFollowPosition(tail, viewport);
  assert.equal(paused, undefined);
  viewport.scrollTop = 220;
  assert.equal(previewFollowPosition(paused, viewport), 220);
});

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

test('write counts use the content, including blank lines but not a trailing line phantom', () => {
  const write = {kind: 'write', input: '+literal\r\n\r\n-plain\r\n', output: '-old\n+new'} as const;
  assert.deepEqual(filePreviewLineCounts({...write, input: ''}, 'pending'), undefined);
  assert.deepEqual(filePreviewLineCounts({...write, input: '+literal'}, 'pending'), {added: 1, source: 'write'});
  assert.deepEqual(filePreviewLineCounts(write, 'done'), {added: 3, source: 'write'});
  assert.deepEqual(filePreviewLineCounts({...write, input: '+literal\r\n\r\n-plain'}, 'running'), {added: 3, source: 'write'});
});

test('a partial result cannot replace or double-count the requested edits, but a final diff can differ', () => {
  const input = '*** Begin Patch\n[notes.txt#A204]\nCUT 3.=4\nPUT 8.=8:\n+one\n+two\n+three\n*** End Patch';
  const edit = {kind: 'edit', input, output: '-3 old\n+3 one'} as const;
  const requested = {added: 3, removed: 3, source: 'request'};
  assert.deepEqual(filePreviewLineCounts({...edit, output: ''}, 'pending'), requested);
  assert.deepEqual(filePreviewLineCounts(edit, 'streaming'), requested);
  assert.deepEqual(filePreviewLineCounts({...edit, output: 'Patched notes.txt'}, 'running'), requested);
  assert.deepEqual(filePreviewLineCounts(edit, 'done'), {added: 1, removed: 1, source: 'diff'});
  assert.deepEqual(filePreviewLineCounts({...edit, output: ' 3 unchanged'}, 'done'), {added: 0, removed: 0, source: 'diff'});
  assert.deepEqual(filePreviewLineCounts({...edit, output: 'Patched notes.txt'}, 'done'), requested);
  assert.deepEqual(filePreviewLineCounts(edit, 'error'), undefined);
});

test('unknown block and register sizes are not reported as line totals', () => {
  const edit = {kind: 'edit', input: '[notes.txt#ABCD]\nCUT 3* @saved\nPUT >7:\n+new', output: ''} as const;
  assert.deepEqual(filePreviewLineCounts(edit, 'pending'), {added: 1, removed: undefined, source: 'request'});
  assert.deepEqual(filePreviewLineCounts({...edit, input: '[notes.txt#ABCD]\nPUT 3.=4 @saved'}, 'pending'),
    {added: undefined, removed: 2, source: 'request'});
  assert.deepEqual(filePreviewLineCounts({...edit, input: '*** Begin Patch\n*** Delete File: notes.txt\n*** End Patch'}, 'pending'), undefined);
});

test('a Codex patch counts source changes, not file markers or context', () => {
  const input = '*** Begin Patch\n*** Update File: notes.txt\n@@ heading\n context\n-old\n+\n+new\n*** End Patch';
  assert.deepEqual(filePreviewLineCounts({kind: 'edit', input, output: ''}, 'pending'), {added: 2, removed: 1, source: 'request'});
});

test('unified output counts hunk rows, even when changed text looks like a file header', () => {
  const output = [
    'diff --git a/notes.txt b/notes.txt', '--- a/notes.txt', '+++ b/notes.txt',
    '@@ -1,2 +1,3 @@', ' context', '--- old source', '+++ new source', '+', '\\ No newline at end of file',
    '@@ -8 +9 @@', '-old', '+new', '-- ', '+trailing signature',
  ].join('\r\n');
  assert.deepEqual(filePreviewLineCounts({kind: 'edit', input: 'replacement', output}, 'done'),
    {added: 3, removed: 2, source: 'diff'});
});

test('replacement text and status messages are not counts, but standalone diff snapshots are', () => {
  const edit = {kind: 'edit', input: '-a literal option\n+a literal value', output: '- Updated notes.txt'} as const;
  assert.deepEqual(filePreviewLineCounts(edit, 'running'), undefined);
  assert.deepEqual(filePreviewLineCounts({...edit, output: '--- a/notes.txt\n+++ b/notes.txt'}, 'running'), undefined);
  assert.deepEqual(filePreviewLineCounts({...edit, output: ' 3 context\n+4 new'}, 'streaming'), {added: 1, removed: 0, source: 'diff'});
  assert.deepEqual(filePreviewLineCounts({...edit, output: '- old\n+ new'}, 'done'), {added: 1, removed: 1, source: 'diff'});
});
