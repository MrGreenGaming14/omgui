import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseTranscript} from './transcript';

test('transcript files retain safe display metadata without exposing host paths or raw bytes', () => {
  const safe = { name: 'deck.ppt', kind: 'Legacy PowerPoint (.ppt)', bytes: 128 };
  const transcript = { status: '', working: false, decisions: [] };
  const parsed = parseTranscript(JSON.stringify({
    ...transcript,
    messages: [{ id: '1', role: 'user', text: '', files: [{ ...safe, path: '/private/files-abc/1/deck.ppt', raw: [1, 2] }] }],
  }));
  assert.deepEqual(parsed.messages[0]?.files, [safe]);
  assert.throws(() => parseTranscript(JSON.stringify({
    ...transcript,
    messages: [{ id: '1', role: 'user', text: '', files: [{ name: '../escape.txt', kind: 'Text file', bytes: 10 }] }],
  })), /Invalid transcript file/);
});

test('projects transcript data and rejects malformed messages or status', () => {
  const message = { id: 'm1', role: 'assistant', text: 'Hello' };
  assert.deepEqual(
    parseTranscript(JSON.stringify({
      messages: [{ ...message, hidden: true }], status: 'Working', working: true, activeTurn: '42', decisions: [], hidden: true,
    })),
    { messages: [message], status: 'Working', working: true, activeTurn: '42', decisions: [] },
  );
  for (const transcript of [
    null,
    { messages: {}, status: '', working: false, decisions: [] },
    { messages: [null], status: '', working: false, decisions: [] },
    { messages: [{ ...message, text: 42 }], status: '', working: false, decisions: [] },
    { messages: [], status: null, working: false, decisions: [] },
    { messages: [], status: '', working: 'false', decisions: [] },
    { messages: [], status: 'Working', working: true, activeTurn: 42, decisions: [] },
    { messages: [], status: '', working: false },
  ]) {
    assert.throws(() => parseTranscript(JSON.stringify(transcript)), /Invalid transcript/);
  }
});

test('transcript commands keep raw names, descriptions and alias order', () => {
  const transcript = {messages: [], status: '', working: false, decisions: []};
  const parse = (commands: unknown) => parseTranscript(JSON.stringify({...transcript, commands}));
  const command = {name: '/skill:Docs/write', description: 'Write docs', aliases: ['Raw', 'write-docs']};
  const commands = [command, {name: 'resume'}, {name: 'branch'}];
  assert.deepEqual(parse([{...command, internal: true}, ...commands.slice(1)]), {...transcript, commands});
  assert.deepEqual(parse(undefined), transcript);
  assert.deepEqual(parse([]), {...transcript, commands: []});
  for (const invalid of [null, {}, [null], [[]], [{...command, name: 3}],
    [{...command, description: null}], [{...command, aliases: 'Raw'}], [{...command, aliases: [null]}]]) {
    assert.throws(() => parse(invalid), /Invalid transcript command/);
  }
});

test('transcript todos preserve order, state and optional phase without forwarding extra fields', () => {
  const transcript = {messages: [], status: '', working: false, decisions: []};
  const parse = (todos: unknown) => parseTranscript(JSON.stringify({...transcript, todos}));
  const active = {id: '9', text: 'Review changes', state: 'in_progress', phase: ' Phase 2 '};
  const todos = [
    active,
    {id: '5', text: 'Write tests', state: 'pending'},
    {id: '4', text: 'First draft', state: 'done'},
    {id: '7', text: 'Await credentials', state: 'blocked'},
    {id: '6', text: 'Superseded task', state: 'cancelled'},
  ];
  assert.deepEqual(parse([{...active, internal: true}, ...todos.slice(1)]), {...transcript, todos});
  assert.deepEqual(parse(undefined), transcript);
  assert.deepEqual(parse([]), {...transcript, todos: []});
  for (const invalid of [
    null, {}, [null], [[]], [{...active, id: 9}], [{...active, text: false}],
    [{...active, state: 'running'}], [{...active, phase: null}],
  ]) {
    assert.throws(() => parse(invalid), /Invalid transcript todo/);
  }
});

test('transcript activities preserve ordered summaries and distinguish unknown from a zero duration', () => {
  const read = {id: '1', role: 'tool', text: 'read\n\nResult:\nFull file content',
    activity: {kind: 'file', label: 'Read 1 file', status: 'done', durationMs: 0}};
  const thought = {id: '2', role: 'reasoning', text: 'Private to the expanded row',
    activity: {kind: 'thought', label: 'Thought', status: null, durationMs: null}};
  const transcript = {status: '', working: false, decisions: []};
  const parse = (activity: unknown) => parseTranscript(JSON.stringify({
    ...transcript, messages: [{...read, activity}, thought],
  }));
  assert.deepEqual(parse({...read.activity, raw: {path: '/private'}}), {...transcript, messages: [read, thought]});
  for (const invalid of [{kind: 'markdown'}, {status: 'success'}, {durationMs: -1}, {durationMs: '4'}]) {
    assert.throws(() => parse({...read.activity, ...invalid}), /Invalid transcript activity/);
  }
});

test('transcript activities preserve awaiting approval and denied states', () => {
  for (const status of ['awaiting-approval', 'denied']) {
    const activity = {kind: 'command', label: 'Bash: pwd', status, durationMs: null};
    const transcript = parseTranscript(JSON.stringify({
      messages: [{id: '1', role: 'tool', text: '', activity}], status: '', working: true, decisions: [],
    }));
    assert.deepEqual(transcript.messages[0]?.activity, activity);
  }
});

test('transcript previews preserve literal input, streamed output, file paths and actual start timestamps', () => {
  const command = {kind: 'command', input: "printf '<tool>\\n'", output: '<tool>\n', startedAt: 1_771_236_000_000};
  const edit = {kind: 'edit', input: '*** Update File: notes.md\n-old\n+new', output: ''};
  const write = {kind: 'write', input: 'Title\n\nText', output: '', path: 'orchard.ts'};
  const call = (preview: unknown) => ({
    id: 'call', role: 'tool', text: '',
    activity: {kind: 'tool', label: 'Call', status: 'pending', durationMs: null, preview},
  });
  const base = {status: '', working: true, decisions: []};
  const parse = (...previews: unknown[]) => parseTranscript(JSON.stringify({
    ...base, messages: previews.map(call),
  }));
  assert.deepEqual(parse({...command, raw: ['not public']}, edit, write), {
    ...base, messages: [call(command), call(edit), call(write)],
  });
  for (const invalid of [
    null, [], {...command, kind: 'read'}, {...command, input: null}, {...command, output: []},
    {...command, startedAt: null}, {...command, startedAt: -1}, {...command, startedAt: 1.5},
    {...command, startedAt: Number.MAX_SAFE_INTEGER + 1}, {...write, path: {}},
  ]) {
    assert.throws(() => parse(invalid), /Invalid transcript activity preview/);
  }
});

test('composer activity is independent from historical transcript messages', () => {
  const transcript = {status: 'Running', working: true, messages: [], decisions: []};
  const parse = (composerActivity: unknown) => parseTranscript(JSON.stringify({...transcript, composerActivity}));
  const retry = {kind: 'retry', detail: 'Connection reset (attempt 2/3)'};
  assert.deepEqual(parse({...retry, internal: 'not for display'}), {...transcript, composerActivity: retry});
  assert.equal(parse({kind: 'thinking'}).composerActivity?.kind, 'thinking');
  assert.equal(parse(undefined).composerActivity, undefined);
  for (const activity of [null, {kind: 'unknown'}, {kind: 'tool', detail: 3}]) {
    assert.throws(() => parse(activity), /Invalid composer activity/);
  }
});

test('transcript images retain journal order, not local paths or bytes', () => {
  const first = {key: 'a'.repeat(24) + '1', label: 'Image 1'};
  const second = {key: null, label: 'Image 2'};
  const message = {id: '1', role: 'user', text: ''};
  const transcript = {status: '', working: false, decisions: []};
  const parse = (images: unknown) => parseTranscript(JSON.stringify({
    ...transcript, messages: [{...message, images}],
  }));
  assert.deepEqual(parse([{...first, path: '/private/file.png', bytes: [1, 2, 3]}, second]), {
    ...transcript, messages: [{...message, images: [first, second]}],
  });
  for (const key of ['../1.png', 'file:///tmp/1.png', 'a'.repeat(24) + '9', 'a'.repeat(24) + '\n']) {
    assert.throws(() => parse([{...first, key}]), /Invalid sent image key/);
  }
});

test('projects pending decisions and rejects malformed decision options', () => {
  const decision = {
    id: '18446744073709551615', kind: 'approval', title: 'Approve command?', body: 'Command details',
    options: [{ value: 'deny', label: 'Deny' }], multi: false, fields: null,
    target: null, sessionScope: null, status: 'waiting', reason: null,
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

test('keeps a decision target and a settled reason, and defaults what older peers omit', () => {
  const base = {
    id: '12', kind: 'approval', title: 'read', body: 'Allow tool: read\nPath: /workspace/proj',
    options: [{ value: 'allow_once', label: 'Allow once' }], multi: false, fields: null,
  };
  const parse = (row: unknown) => parseTranscript(JSON.stringify({messages: [], status: 'Waiting', working: false, decisions: [row]}));
  assert.deepEqual(parse(base).decisions[0], {...base, target: null, sessionScope: null, status: 'waiting', reason: null});
  const settled = {...base, target: '/workspace/proj/README.md:1', sessionScope: 'file', status: 'cancelled', reason: 'omp stopped before this was answered'};
  assert.deepEqual(parse(settled).decisions[0], settled);
  for (const invalid of [{status: 'answered'}, {reason: 1}, {target: 2}, {sessionScope: 2}]) {
    assert.throws(() => parse({...base, ...invalid}), /pending decision/);
  }
});
