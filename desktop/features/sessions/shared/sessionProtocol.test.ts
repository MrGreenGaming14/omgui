import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {SessionRow} from '../../../app/shared/api';
import {parseHarnesses, parseSessionRows} from './wiring';
import {parseSessionChanges} from './sessionProtocol';

const row: SessionRow = {
  id: 'session-id',
  title: 'Example session',
  project: null,
  delegated: false,
  harness: null,
  node: 'local',
  waiting: false,
  working: false,
  bound: true,
  updated: -1,
};

function withWireSeq(seq: string): string {
  return `{"seq":${seq},${JSON.stringify({ ...row, extra: 'not public' }).slice(1)}`;
}

test('streamed text belongs to a changed session and has an ordered, safe range', () => {
  const delta = {session: 's', stream: 'token', from: 0, to: 1, id: '42', role: 'assistant', text: 'hello'};
  const batch = {cursor: '1', resync: false, changed: ['s'], removed: [], deltas: [delta]};
  assert.deepEqual(parseSessionChanges(batch), batch);
  assert.throws(() => parseSessionChanges({...batch, deltas: [{...delta, stream: ''}]}), /Invalid message stream/);
  for (const bad of [{session: 'other'}, {id: '0'}, {role: 'tool'}, {to: 0}, {from: -1},
    {to: 1.5}, {to: Number.MAX_SAFE_INTEGER + 1}, {text: []}, {raw: 'internal'}]) {
    assert.throws(() => parseSessionChanges({...batch, deltas: [{...delta, ...bad}]}), /Invalid transcript/);
  }
  assert.throws(() => parseSessionChanges({...batch, resync: true}), /Invalid session/);
  assert.throws(() => parseSessionChanges({...batch, removed: ['s']}), /Invalid transcript/);
});

test('preserves harness readiness and rejects malformed choices', () => {
  const choices = [
    {id: 'omp', unavailableReason: null},
    {id: 'codex', unavailableReason: '`codex` not found'},
    {id: 'omp2', deferred: true, unavailableReason: null},
  ];
  assert.deepEqual(parseHarnesses(JSON.stringify(choices)), choices);
  for (const json of [
    '{}', '[null]', '["omp"]', '[{"id":"omp"}]', '[{"id":"/usr/bin/omp","unavailableReason":null}]',
    '[{"id":"omp","unavailableReason":null,"deferred":true}]',
    '[{"id":"omp2","unavailableReason":null,"deferred":false}]',
    '[{"id":"omp2","unavailableReason":null,"deferred":"true"}]',
    '[{"id":"omp2","unavailableReason":"missing","deferred":true}]',
  ]) {
    assert.throws(() => parseHarnesses(json), /Invalid harness list/);
  }
});

test('rejects malformed native session lists and rows', () => {
  for (const json of ['[', 'null', '{}', '[null]', '[[]]', JSON.stringify([row])]) {
    assert.throws(() => parseSessionRows(json), `accepted ${json}`);
  }
  for (const wrongField of [
    { id: 1 }, { title: null }, { project: false }, { harness: {} }, { node: null },
    { delegated: 'false' },
    { waiting: 'false' }, { working: 'true' }, { bound: 1 }, { updated: '1' }, { updated: 1.5 },
  ]) {
    const json = JSON.stringify([{ ...row, seq: 0, ...wrongField }]);
    assert.throws(() => parseSessionRows(json), `accepted ${json}`);
  }
  for (const seq of ['"1"', 'null', '-1', '1.5', '1e400']) {
    assert.throws(() => parseSessionRows(`[${withWireSeq(seq)}]`), `accepted seq ${seq}`);
  }
});

test('projects only renderer fields while accepting the maximum native sequence', () => {
  const named = { ...row, id: 'second', project: 'work', delegated: true, harness: 'example', working: true };
  const json = `[${withWireSeq('18446744073709551615')},${JSON.stringify({ ...named, seq: 0 })}]`;
  assert.deepEqual(parseSessionRows(json), [row, named]);
  assert.deepEqual(parseSessionRows('[]'), []);
});
