import assert from 'node:assert/strict';
import {test} from 'node:test';
import {qrPath} from './webQr';

function modules(url: string) {
  const {path, size} = qrPath(url);
  const grid = Array.from({length: size}, () => new Array<boolean>(size).fill(false));
  for (const m of path.matchAll(/M(\d+) (\d+)h1v1h-1z/g)) grid[Number(m[2])][Number(m[1])] = true;
  return {grid, size};
}

test('size follows the smallest fitting version and includes the quiet zone', () => {
  assert.equal(qrPath('https://a.ts.net/').size, 21 + 8);
  assert.equal(qrPath('https://a.ts.net:8443/').size, 25 + 8);
});

test('finder patterns, timing and empty quiet zone', () => {
  const {grid, size} = modules('https://host.tail1234.ts.net:8443/?t=abc');
  for (let i = 0; i < 4; i++) for (let j = 0; j < size; j++) assert.equal(grid[i][j] || grid[j][i] || grid[size - 1 - i][j] || grid[j][size - 1 - i], false);
  for (const [ox, oy] of [[4, 4], [size - 11, 4], [4, size - 11]]) {
    for (let i = 0; i < 7; i++) assert.ok(grid[oy][ox + i] && grid[oy + 6][ox + i] && grid[oy + i][ox] && grid[oy + i][ox + 6]);
    assert.equal(grid[oy + 1][ox + 1], false);
    assert.ok(grid[oy + 3][ox + 3]);
  }
});

test('271 byte URL fits and 272 throws', () => {
  const base = 'https://a.ts.net:8443/?';
  assert.equal(qrPath(base + 'a'.repeat(271 - base.length)).size, 57 + 8);
  assert.throws(() => qrPath(base + 'a'.repeat(272 - base.length)));
});
