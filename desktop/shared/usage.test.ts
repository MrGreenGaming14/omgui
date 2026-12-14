import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseSessionUsage, usageRequests} from './usage';

const session = 'a'.repeat(32);

test('saved session usage distinguishes unknown, measured zero, and partial totals', () => {
  assert.deepEqual(parseSessionUsage(JSON.stringify({
    cost: {value: 0, partial: false}, tokens: {value: null, partial: true},
  })), {cost: {value: 0, partial: false}, tokens: {value: null, partial: true}});
  assert.deepEqual(parseSessionUsage(JSON.stringify({
    cost: {value: 0.0125, partial: true}, tokens: {value: 0, partial: false},
  })), {cost: {value: 0.0125, partial: true}, tokens: {value: 0, partial: false}});
});

test('invalid session usage cannot look like a real total or select an arbitrary saved session', () => {
  for (const invalid of [
    {cost: {value: -1, partial: false}, tokens: {value: 0, partial: false}},
    {cost: {value: null, partial: false}, tokens: {value: 1.5, partial: false}},
    {cost: {value: 0, partial: 'false'}, tokens: {value: 1, partial: false}},
  ]) assert.throws(() => parseSessionUsage(JSON.stringify(invalid)), /Invalid session usage/);
  assert.deepEqual(usageRequests.sessionUsage.parse([session]), [session]);
  assert.throws(() => usageRequests.sessionUsage.parse(['../other-session']), /Invalid session ID/);
});
