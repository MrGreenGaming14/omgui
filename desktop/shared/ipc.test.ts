import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { SessionRow } from './api';
import { assertRendererSender, parseHarnesses, parseSessionRows, parseTranscript, requests } from './ipc';

const expectedURL = 'file:///app/desktop/dist/renderer/index.html';

const row: SessionRow = {
  id: 'session-id',
  title: 'Example session',
  project: null,
  harness: null,
  node: 'local',
  waiting: false,
  bound: true,
  updated: -1,
};

function withWireSeq(seq: string): string {
  return `{"seq":${seq},${JSON.stringify({ ...row, extra: 'not public' }).slice(1)}`;
}

test('rejects a sender that is not the expected main frame, even at the right URL', () => {
  assert.throws(() => assertRendererSender(false, expectedURL, expectedURL), /Unauthorized/);
});

test('requires the exact local renderer URL for the expected main frame', () => {
  assertRendererSender(true, expectedURL, expectedURL);
  for (const url of [undefined, `${expectedURL}?view=history`, `${expectedURL}#history`, 'file:///elsewhere/index.html']) {
    assert.throws(() => assertRendererSender(true, url, expectedURL), /Unauthorized/);
  }
});

test('rejects unexpected IPC arguments, including a renderer-supplied project or data directory', () => {
  const unexpected = [
    [requests.listSessions, ['/tmp/session-store']],
    [requests.harnesses, [undefined]],
    [requests.transcript, []],
    [requests.transcript, [row.id, '/tmp/session-store']],
    [requests.startSession, ['omp', '/tmp/project']],
    [requests.send, [row.id]],
    [requests.send, [row.id, 'Hello', '/tmp/session-store']],
    [requests.interrupt, []],
    [requests.answer, [row.id, '1', ['deny'], '', '/tmp/session-store']],
  ] as const;
  for (const [request, args] of unexpected) {
    assert.throws(() => request.parse(args), /arguments/);
  }
});

test('rejects empty, oversized and nonlocal IDs on session requests', () => {
  for (const id of [null, 42, '', '.', '..', '.hidden', '../session', 'a/b', 'a\\b',
    'remote:peer:session', 'session\n', 'x'.repeat(129)]) {
    assert.throws(() => requests.transcript.parse([id]), /session ID/);
    assert.throws(() => requests.send.parse([id, 'Hello']), /session ID/);
    assert.throws(() => requests.interrupt.parse([id]), /session ID/);
  }
  assert.deepEqual(requests.transcript.parse(['hello-1_2.v3']), ['hello-1_2.v3']);
});

test('rejects project paths and oversized or malformed harness names', () => {
  for (const harness of [null, '', '/tmp/omp', 'C:\\omp', '../omp', 'o mp', 'omp\n', 'x'.repeat(65)]) {
    assert.throws(() => requests.startSession.parse([harness]), /harness ID/);
  }
  assert.deepEqual(requests.startSession.parse(['omp2']), ['omp2']);
});

test('rejects invalid message text without trimming a valid draft', () => {
  for (const text of [null, {}, '', ' \t\n', 'a\0b', 'x'.repeat(65_537)]) {
    assert.throws(() => requests.send.parse([row.id, text]), /Invalid message/);
  }
  assert.deepEqual(requests.send.parse([row.id, '  code\n    here  ']), [row.id, '  code\n    here  ']);
});

test('accepts native harness IDs but rejects a path or nonstring item', () => {
  assert.deepEqual(parseHarnesses('["omp","omp2"]'), ['omp', 'omp2']);
  for (const json of ['{}', '[null]', '["/usr/bin/omp"]']) {
    assert.throws(() => parseHarnesses(json), /Invalid harness list/);
  }
});

test('rejects unbounded or malformed decision answers without coercing IDs or text', () => {
  for (const id of [1, '', '0', '01', '-1', '1\n', '18446744073709551616', '1'.repeat(100)]) {
    assert.throws(() => requests.answer.parse([row.id, id, ['deny'], '']), /decision ID/);
  }
  for (const [values, reason] of [
    ['deny', ''],
    [[false], ''],
    [Array.from({ length: 257 }, () => 'x'), ''],
    [['x'.repeat(524_288), 'y'.repeat(524_289)], ''],
    [[], 'x'.repeat(1_048_577)],
    [['deny'], null],
  ] as const) {
    assert.throws(() => requests.answer.parse([row.id, '1', values, reason]), /decision answer/);
  }
  const response = [row.id, '18446744073709551615', ['deny'], '  reason\n'] as const;
  assert.deepEqual(requests.answer.parse(response), response);
});

test('projects transcript data and rejects malformed messages or status', () => {
  const message = { id: 'm1', role: 'assistant', text: 'Hello' };
  assert.deepEqual(
    parseTranscript(JSON.stringify({
      messages: [{ ...message, hidden: true }], status: 'Working', working: true, decisions: [], hidden: true,
    })),
    { messages: [message], status: 'Working', working: true, decisions: [] },
  );
  for (const transcript of [
    null,
    { messages: {}, status: '', working: false, decisions: [] },
    { messages: [null], status: '', working: false, decisions: [] },
    { messages: [{ ...message, text: 42 }], status: '', working: false, decisions: [] },
    { messages: [], status: null, working: false, decisions: [] },
    { messages: [], status: '', working: 'false', decisions: [] },
    { messages: [], status: '', working: false },
  ]) {
    assert.throws(() => parseTranscript(JSON.stringify(transcript)), /Invalid transcript/);
  }
});

test('projects pending decisions and rejects malformed decision options', () => {
  const decision = {
    id: '18446744073709551615', kind: 'approval', title: 'Approve command?', body: 'Command details',
    options: [{ value: 'deny', label: 'Deny' }], multi: false, fields: null,
  };
  const transcript = { messages: [], status: 'Waiting', working: false };
  assert.deepEqual(parseTranscript(JSON.stringify({
    ...transcript, decisions: [{ ...decision, options: [{ ...decision.options[0], hidden: true }], hidden: true }],
  })), { ...transcript, decisions: [decision] });
  for (const invalid of [
    { id: 1 }, { title: null }, { kind: true }, { body: null }, { multi: 'false' },
    { fields: {} }, { options: [null] }, { options: [{ value: 'deny', label: 1 }] },
  ]) {
    assert.throws(
      () => parseTranscript(JSON.stringify({ ...transcript, decisions: [{ ...decision, ...invalid }] })),
      /pending decision/,
    );
  }
});

test('rejects malformed native session lists and rows', () => {
  for (const json of ['[', 'null', '{}', '[null]', '[[]]', JSON.stringify([row])]) {
    assert.throws(() => parseSessionRows(json), `accepted ${json}`);
  }
  for (const wrongField of [
    { id: 1 }, { title: null }, { project: false }, { harness: {} }, { node: null },
    { waiting: 'false' }, { bound: 1 }, { updated: '1' }, { updated: 1.5 },
  ]) {
    const json = JSON.stringify([{ ...row, seq: 0, ...wrongField }]);
    assert.throws(() => parseSessionRows(json), `accepted ${json}`);
  }
  for (const seq of ['"1"', 'null', '-1', '1.5', '1e400']) {
    assert.throws(() => parseSessionRows(`[${withWireSeq(seq)}]`), `accepted seq ${seq}`);
  }
});

test('projects only renderer fields while accepting the maximum native sequence', () => {
  const named = { ...row, id: 'second', project: 'work', harness: 'example' };
  const json = `[${withWireSeq('18446744073709551615')},${JSON.stringify({ ...named, seq: 0 })}]`;
  assert.deepEqual(parseSessionRows(json), [row, named]);
  assert.deepEqual(parseSessionRows('[]'), []);
});
