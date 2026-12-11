import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createTranscriptTextMatcher} from './transcriptFind';

function matches(query: string, ...text: string[]) {
  const parts = text.map((data, index) => ({data, index}));
  const found: number[][] = [];
  createTranscriptTextMatcher(query)?.(parts, (first, start, last, end) => {
    found.push([first.index, start, last.index, end]);
  });
  return found;
}

test('case-insensitive literal matches retain UTF-16 offsets across inline parts', () => {
  // Lowercasing the prefix would expand İ; the emoji occupies two UTF-16 units.
  assert.deepEqual(matches('[CAFÉ]', 'İ🙂 [ca', 'fé] CAFE\u0301 [CAFÉ]'), [
    [0, 4, 1, 3],
    [1, 10, 1, 16],
  ]);
  assert.deepEqual(matches('𐐨', '🙂𐐀𐐨'), [[0, 2, 0, 4], [0, 4, 0, 6]]);
});

test('adjacent matches are nonoverlapping and stay within their inline parts', () => {
  assert.deepEqual(matches('aa', 'Aa', 'aaA'), [[0, 0, 0, 2], [1, 0, 1, 2]]);
});
