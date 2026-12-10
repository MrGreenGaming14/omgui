import assert from 'node:assert/strict';
import test from 'node:test';
import {pngSize} from './png';

function header(width: number, height: number) {
  // A view need not start at byte zero in its backing buffer (e.g. a Node Buffer).
  const bytes = new Uint8Array(new ArrayBuffer(64), 7, 33);
  bytes.set([137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82]);
  const view = new DataView(bytes.buffer, bytes.byteOffset);
  view.setUint32(16, width);
  view.setUint32(20, height);
  return bytes;
}

test('PNG size respects the byte view, signature, IHDR type and length', () => {
  const bytes = header(320, 180);
  assert.deepEqual(pngSize(bytes), {width: 320, height: 180});
  assert.equal(pngSize(bytes.subarray(0, 24)), null);
  for (const index of [0, 7, 11, 15]) {
    const malformed = bytes.slice();
    malformed[index] ^= 1;
    assert.equal(pngSize(malformed), null);
  }
});

test('refuses empty or excessive dimensions before raster decoding', () => {
  for (const [w, h] of [[0, 1], [1, 0], [8193, 1], [1, 8193], [4096, 4097], [0xffffffff, 0xffffffff]]) {
    assert.equal(pngSize(header(w, h)), null);
  }
  assert.deepEqual(pngSize(header(8192, 2048)), {width: 8192, height: 2048});
});
