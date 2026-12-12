import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {Transcript, TranscriptActivityPreview} from '../shared/api';
import {activityHistory, activityPageStart, createTranscriptStore, latestToolIndex, sameTranscript} from './transcriptModel';

function call(id: string, preview: TranscriptActivityPreview, status: 'pending' | 'running' | 'done'): Transcript['messages'][number] {
  return {id, role: 'tool', text: '', activity: {kind: 'tool', label: id, status, durationMs: null, preview}};
}

test('transcript refresh preserves input, output, path and start changes on an existing call', () => {
  const command = {kind: 'command', input: 'printf first', output: 'first\n'} as const;
  const snapshot = (preview: TranscriptActivityPreview): Transcript => ({
    messages: [call('command', preview, 'running')], status: '', working: true, decisions: [],
  });
  const previous = snapshot(command);
  for (const update of [
    {...command, input: 'printf first; printf second'},
    {...command, output: 'first\nsecond\n'},
    {...command, startedAt: 1_771_236_000_000},
  ]) {
    assert.equal(sameTranscript(previous, snapshot(update)), false);
  }
  assert.equal(sameTranscript(previous, snapshot({...command})), true);
  const write = {kind: 'write', input: 'const value = 1;', output: ''} as const;
  assert.equal(sameTranscript(snapshot(write), snapshot({...write, path: 'orchard.ts'})), false);
});

test('transcript refresh preserves todo-only updates and clears', () => {
  const first = {id: 'first', text: 'Review the plan', state: 'in_progress', phase: 'Planning'} as const;
  const second = {id: 'second', text: 'Apply the changes', state: 'pending'} as const;
  const empty: Transcript = {messages: [], status: '', working: true, decisions: []};
  const previous: Transcript = {...empty, todos: [first, second]};

  assert.equal(sameTranscript(empty, previous), false);
  assert.equal(sameTranscript(previous, empty), false);
  assert.equal(sameTranscript(previous, {...empty, todos: []}), false);
  assert.equal(sameTranscript(empty, {...empty, todos: []}), true);
  assert.equal(sameTranscript(previous, {...empty, todos: [{...first}, {...second}]}), true);
  for (const todo of [
    {...first, id: 'replacement'},
    {...first, text: 'Review the revised plan'},
    {...first, state: 'blocked'} as const,
    {...first, phase: 'Review'},
  ]) {
    assert.equal(sameTranscript(previous, {...empty, todos: [todo, second]}), false);
  }
  assert.equal(sameTranscript(previous, {...empty, todos: [second, first]}), false);
});

test('transcript refresh preserves OMP inventory-only updates and clears', () => {
  const empty: Transcript = {messages: [], status: '', working: false, decisions: []};
  const first = {name: 'skill:Docs/write', description: 'Write docs', aliases: ['write', 'docs']};
  const second = {name: 'compact'};
  const previous = {...empty, commands: [first, second]};
  const cleared = {...empty, commands: []};
  assert.equal(sameTranscript(empty, previous), false);
  assert.equal(sameTranscript(previous, empty), false);
  assert.equal(sameTranscript(previous, cleared), false);
  assert.equal(sameTranscript(empty, cleared), false);
  assert.equal(sameTranscript(previous, {...empty, commands: [{...first, aliases: [...first.aliases]}, {...second}]}), true);
  for (const changed of [
    {...first, name: 'skill:docs/write'},
    {...first, description: 'Update docs'},
    {...first, aliases: ['rewrite', 'docs']},
    {...first, aliases: ['docs', 'write']},
    {...first, aliases: []},
  ]) {
    assert.equal(sameTranscript(previous, {...empty, commands: [changed, second]}), false);
  }
  assert.equal(sameTranscript(previous, {...empty, commands: [second, first]}), false);
});

test('the reported child model updates even when the transcript did not change', () => {
  const before: Transcript = {messages: [], status: 'Working', working: true, decisions: []};
  assert.equal(sameTranscript(before, {...before, model: 'actual/model'}), false);
});

test('a long activity run spans pages, rolls the old tool into history, and folds completely on reply', () => {
  const messages: Transcript['messages'] = [{id: 'prompt', role: 'user', text: 'Go'}];
  for (let i = 1; i <= 30; i++) {
    messages.push({id: `thinking${i}`, role: 'reasoning', text: 'Plan'});
    messages.push(call(`call${i}`, {kind: 'command', input: 'pwd', output: '/tmp'}, 'done'));
  }
  assert.equal(activityPageStart(messages, messages.length - 32), 1);
  assert.equal(latestToolIndex(messages), 60);
  assert.deepEqual(activityHistory(messages, 1, latestToolIndex(messages)), {end: 60, label: '29 tool calls · 30 thoughts'});
  messages.push({id: 'read', role: 'tool', text: 'Read file'});
  assert.equal(latestToolIndex(messages), 61);
  assert.deepEqual(activityHistory(messages, 1, latestToolIndex(messages)), {end: 61, label: '30 tool calls · 30 thoughts'});
  messages.push({id: 'reply', role: 'assistant', text: 'Done'});
  assert.equal(latestToolIndex(messages), -1);
  assert.deepEqual(activityHistory(messages, 1, -1), {end: 62, label: '31 tool calls · 30 thoughts'});
});

test('the newest tool wins even when pending, and queued input does not close it', () => {
  const command = {kind: 'command', input: 'pwd', output: ''} as const;
  const messages = [call('first', command, 'running'), call('next', command, 'pending'),
    {id: 'queued', role: 'queued', text: 'Later'}];
  assert.equal(latestToolIndex(messages), 1);
  assert.equal(activityHistory(messages, 0, 1), undefined);
  messages.push({id: 'irc', role: 'irc', text: 'Status update'});
  assert.equal(latestToolIndex(messages), -1);
  assert.deepEqual(activityHistory(messages, 0, -1), {end: 2, label: '2 tool calls'});
});

function transcript(text: string): Transcript {
  return {messages: [{id: 'reply', role: 'assistant', text}], status: '', working: false, decisions: []};
}

function transcripts(now?: () => number) {
  const reads: {id: string; resolve: (data: Transcript) => void; reject: (error: Error) => void}[] = [];
  const store = createTranscriptStore(id => new Promise((resolve, reject) => { reads.push({id, resolve, reject}); }), now);
  const shown = () => store.getSnapshot().data?.messages[0].text;
  return {store, reads, shown};
}

test('an invalidation during a transcript read requests the latest transcript without reading unrelated sessions', async t => {
  t.mock.timers.enable({apis: ['setTimeout']});
  const {store, reads, shown} = transcripts();
  store.select('a', 0, false);
  reads[0].resolve(transcript('first'));
  await Promise.resolve();
  store.invalidate({resync: false, changed: ['b'], removed: []});
  assert.equal(reads.length, 1);

  store.invalidate({resync: false, changed: ['a'], removed: []});
  store.invalidate({resync: false, changed: ['a'], removed: []});
  t.mock.timers.tick(100);
  store.invalidate({resync: false, changed: ['a'], removed: []});
  t.mock.timers.tick(100);
  assert.equal(reads.length, 2);
  reads[1].resolve(transcript('streaming'));
  await Promise.resolve();
  assert.equal(reads.length, 3);
  reads[2].resolve(transcript('done'));
  await Promise.resolve();
  assert.equal(shown(), 'done');
});

test('a late read from the first A selection cannot overwrite the result of an A → B → A switch', async () => {
  const {store, reads, shown} = transcripts();
  store.select('a', 0, false);
  store.select('b', 0, false);
  store.select('a', 0, false);
  assert.deepEqual(reads.map(({id}) => id), ['a', 'b', 'a']);
  reads[2].resolve(transcript('new A'));
  await Promise.resolve();
  reads[1].reject(new Error('B disconnected'));
  reads[0].resolve(transcript('old A'));
  await Promise.resolve();
  assert.equal(shown(), 'new A');
  assert.equal(store.getSnapshot().error, undefined);
});

test('switching back can reuse a recent transcript, but not after that session changes or the cache ages', async () => {
  let now = 0;
  const {store, reads, shown} = transcripts(() => now);
  store.select('a', 0, false);
  reads[0].resolve(transcript('saved A'));
  await Promise.resolve();
  store.select('b', 0, false);
  reads[1].resolve(transcript('saved B'));
  await Promise.resolve();
  store.select('a', 0, false);
  assert.equal(shown(), 'saved A');
  assert.equal(reads[2].id, 'a');
  assert.equal(store.getSnapshot().revalidating, true);
  reads[2].resolve(transcript('saved A'));
  await Promise.resolve();
  assert.equal(store.getSnapshot().revalidating, undefined);

  store.invalidate({resync: false, changed: ['b'], removed: []});
  store.select('b', 0, false);
  assert.equal(shown(), undefined);
  assert.equal(reads[3].id, 'b');
  reads[3].resolve(transcript('fresh B'));
  await Promise.resolve();
  now += 5 * 60_000;
  store.select('a', 0, false);
  assert.equal(shown(), undefined);
  assert.equal(reads[4].id, 'a');
});

test('old operation responses cannot acknowledge a send revision or repopulate a removed transcript', async () => {
  const {store, reads, shown} = transcripts();
  store.select('a', 0, false);
  store.select('a', 0, true);
  store.select('a', 1, false);
  reads[0].resolve(transcript('before send'));
  await Promise.resolve();
  assert.equal(shown(), undefined);
  assert.equal(store.getSnapshot().revision, undefined);

  reads[1].resolve(transcript('sent'));
  await Promise.resolve();
  assert.equal(shown(), 'sent');
  assert.equal(store.getSnapshot().revision, 1);
  store.refresh();
  store.invalidate({resync: false, changed: [], removed: ['a']});
  reads[2].resolve(transcript('before removal'));
  await Promise.resolve();
  assert.equal(shown(), undefined);
  reads[3].reject(new Error('Session not found'));
  await Promise.resolve();
  assert.equal(store.getSnapshot().error, 'Session not found');
});

test('a turn-only update is published so steering uses the current turn ID', async t => {
  t.mock.timers.enable({apis: ['setTimeout']});
  const {store, reads} = transcripts();
  const working = {...transcript('answer'), working: true, activeTurn: 'first'};
  store.select('a', 0, false);
  reads[0].resolve(working);
  await Promise.resolve();
  store.invalidate({resync: false, changed: ['a'], removed: []});
  t.mock.timers.tick(100);
  reads[1].resolve({...working, activeTurn: 'second'});
  await Promise.resolve();
  assert.equal(store.getSnapshot().data?.activeTurn, 'second');
});

test('a transcript that would overwhelm the cache is reloaded on return', async () => {
  const {store, reads, shown} = transcripts();
  store.select('large', 0, false);
  reads[0].resolve(transcript('x'.repeat(4_000_000)));
  await Promise.resolve();
  store.select('other', 0, false);
  store.select('large', 0, false);
  assert.equal(shown(), undefined);
  assert.equal(reads[2].id, 'large');
});
