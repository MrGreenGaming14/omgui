import assert from 'node:assert/strict';
import {test} from 'node:test';
import {jamRequests} from './jam';

const {jamAction, jamLibrary, jamSnapshot} = jamRequests;

test('Jam snapshots take a board/run revision, optional run ID, and bounded wait', () => {
  for (const revision of ['/tmp/other-profile', 'root:12']) {
    assert.throws(() => jamSnapshot.parse(['s', revision, null, 0]), /Invalid Jam revision/);
  }
  assert.throws(() => jamSnapshot.parse(['../other-session', null, null, 0]), /Invalid session ID/);
  assert.throws(() => jamSnapshot.parse(['s', null, '../other-run', 0]), /Invalid session ID/);
  for (const wait of [NaN, Infinity, -1, 0.5, 30_001, '25000']) {
    assert.throws(() => jamSnapshot.parse(['s', null, null, wait]), /Invalid Jam wait/);
  }
});

test('Jam actions validate IDs, reviews, and incident resolutions', () => {
  assert.throws(() => jamAction.parse(['../other-session', {kind: 'resume', run: 'r1'}]), /Invalid session ID/);
  assert.throws(() => jamAction.parse(['s', {kind: 'read', ids: ['p4', null]}]), /Invalid Jam text/);
  const review = {kind: 'review', run: 'r1', path: 'gate', token: '0123456789abcdef', allow: false};
  assert.throws(() => jamAction.parse(['s', {...review, token: ''}]), /Invalid Jam program review/);
  assert.throws(() => jamAction.parse(['s', {...review, allow: 'no'}]), /Invalid Jam program review/);
  const resolve = {kind: 'resolve', run: 'r1', incident: 1, action: 'skip'};
  assert.throws(() => jamAction.parse(['s', {...resolve, run: '../other-run'}]), /Invalid session ID/);
  for (const incident of [0, 1.5, 1_000_001, '1']) {
    assert.throws(() => jamAction.parse(['s', {...resolve, incident}]), /Invalid Jam incident ID/);
  }
  assert.throws(() => jamAction.parse(['s', {...resolve, action: 'cancel'}]), /Invalid Jam incident resolution/);
  for (const outcome of ['a'.repeat(257), 'a\0', null]) {
    assert.throws(() => jamAction.parse(['s', {...resolve, outcome}]), /Invalid Jam text/);
  }
});

test('saved Jam names never accept a path', () => {
  for (const name of ['../escape', 'C:\\test', '/other', '..']) {
    assert.throws(() => jamLibrary.parse(['s', {kind: 'open', name}]), /Invalid saved Jam name/);
  }
});
