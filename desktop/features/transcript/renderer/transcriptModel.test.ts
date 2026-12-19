import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ActivityPreview, MessageDelta} from '../../../app/shared/api';
import type {Transcript} from '../shared/api';
import {createTranscriptStore, sameTranscript, type TranscriptStore} from './transcriptModel';
import {activityHistory, activityPageStart, isLatestNotice, latestToolIndex} from '../shared/api';
import {jamNoticeLabel} from '../../jam/shared/api';

function call(id: string, preview: ActivityPreview, status: 'pending' | 'running' | 'done'): Transcript['messages'][number] {
  return {id, role: 'tool', text: '', activity: {kind: 'tool', label: id, status, durationMs: null, preview}};
}

test('transcript refresh preserves input, output, path and start changes on an existing call', () => {
  const command = {kind: 'command', input: 'printf first', output: 'first\n'} as const;
  const snapshot = (preview: ActivityPreview): Transcript => ({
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

test('Jam notices fold like IRC and summarize their pings', () => {
  const pings = 'Jam board pings:\n- #main p1 @a mentioned you: One\n- #main p2/r3 @b replied: Two';
  const messages = [{id: 'ping', role: 'jam', text: pings}];
  assert.equal(isLatestNotice(messages, 0), true);
  messages.push({id: 'reply', role: 'assistant', text: 'On it'});
  assert.equal(isLatestNotice(messages, 0), false);
  assert.equal(jamNoticeLabel(pings), 'Jam board · 2 pings');
  assert.equal(jamNoticeLabel('Jam board pings:\n- #main p1 @a mentioned you: One'), 'Jam board · 1 ping');
  assert.equal(jamNoticeLabel('Jam incident run#4: chat worker exited'), 'Jam incident');
  assert.equal(jamNoticeLabel('Node review finished'), 'Jam notice');
});

function transcript(text: string): Transcript {
  return {messages: [{id: 'reply', role: 'assistant', text}], status: '', working: false, decisions: []};
}

function transcripts(now?: () => number) {
  const reads: {id: string; resolve: (data: Transcript) => void; reject: (error: Error) => void}[] = [];
  const pendingFrames = new Map<number, FrameRequestCallback>();
  let frame = 0;
  const store = createTranscriptStore(id => new Promise((resolve, reject) => { reads.push({id, resolve, reject}); }), now, {
    requestAnimationFrame: callback => { pendingFrames.set(++frame, callback); return frame; },
    cancelAnimationFrame: id => { pendingFrames.delete(id); },
  });
  const shown = () => store.getSnapshot().data?.messages[0]?.text;
  const flushFrame = () => {
    const callbacks = [...pendingFrames.values()];
    pendingFrames.clear();
    for (const callback of callbacks) callback(0);
  };
  return {store, reads, shown, pendingFrames, flushFrame};
}

function append(stream: string, from: number, text: string, id = 'reply', role: MessageDelta['role'] = 'assistant'): MessageDelta {
  return {session: 'a', stream, from, to: from + 1, id, role, text};
}

function push(store: TranscriptStore, ...deltas: MessageDelta[]) {
  store.invalidate({resync: false, changed: [...new Set(deltas.map(delta => delta.session))], removed: [], deltas});
}

test('output speed measures live text between deliveries, not history, prompt time or other sessions', async () => {
  let time = 0;
  const {store, reads} = transcripts(() => time);
  store.select('a');
  reads[0].resolve({...transcript('history'.repeat(500)), working: true, stream: 'one'});
  await Promise.resolve();
  time = 8000;
  push(store, append('one', 0, 'first batch'));
  assert.equal(store.getOutputRate(), undefined);
  time += 200;
  push(store, append('one', 1, 'abcd'));
  assert.equal(store.getOutputRate(), undefined);
  time += 300;
  push(store, {...append('one', 0, 'other session'), session: 'b'}, append('one', 2, '界'), append('one', 3, '!'));
  assert.equal(store.getOutputRate(), 4);
  time += 500;
  push(store, append('one', 4, 'abcdefghijklmnop'));
  assert.equal(store.getOutputRate(), 6);
  time += 2000;
  assert.equal(store.getOutputRate(), undefined);
  push(store, append('one', 5, 'resumed'));
  assert.equal(store.getOutputRate(), undefined);
  time += 1000;
  push(store, append('one', 6, 'abcd'));
  assert.equal(store.getOutputRate(), 1);
  store.select('b');
  assert.equal(store.getOutputRate(), undefined);
});

test('reasoning counts as output, but gap recovery and a new turn start with no rate', async () => {
  let time = 0;
  const {store, reads} = transcripts(() => time);
  store.select('a');
  reads[0].resolve({...transcript(''), working: true, activeTurn: '1', stream: 'one'});
  await Promise.resolve();
  push(store, append('one', 0, 'plan', 'thought', 'reasoning'));
  time = 1000;
  push(store, append('one', 1, 'thinking', 'thought', 'reasoning'));
  assert.equal(store.getOutputRate(), 2);
  push(store, append('one', 3, 'gap'));
  assert.equal(store.getOutputRate(), undefined);
  reads[1].resolve({...transcript('completed'), working: true, activeTurn: '2', stream: 'two'});
  await Promise.resolve();
  push(store, append('two', 0, 'new reply'));
  assert.equal(store.getOutputRate(), undefined);
});

test('an invalidation during a transcript read requests the latest transcript without reading unrelated sessions', async t => {
  t.mock.timers.enable({apis: ['setTimeout']});
  const {store, reads, shown} = transcripts();
  store.select('a');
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
  store.select('a');
  store.select('b');
  store.select('a');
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
  store.select('a');
  reads[0].resolve(transcript('saved A'));
  await Promise.resolve();
  store.select('b');
  reads[1].resolve(transcript('saved B'));
  await Promise.resolve();
  store.select('a');
  assert.equal(shown(), 'saved A');
  assert.equal(reads[2].id, 'a');
  assert.equal(store.getSnapshot().revalidating, true);
  reads[2].resolve(transcript('saved A'));
  await Promise.resolve();
  assert.equal(store.getSnapshot().revalidating, undefined);

  store.invalidate({resync: false, changed: ['b'], removed: []});
  store.select('b');
  assert.equal(shown(), undefined);
  assert.equal(reads[3].id, 'b');
  reads[3].resolve(transcript('fresh B'));
  await Promise.resolve();
  now += 5 * 60_000;
  store.select('a');
  assert.equal(shown(), undefined);
  assert.equal(reads[4].id, 'a');
});

test('a queued delivery invalidates its session without replacing the active stream', async () => {
  const {store, reads, flushFrame} = transcripts();
  store.select('b');
  reads[0].resolve(transcript('before delivery'));
  await Promise.resolve();
  store.select('a');
  const active = transcript('first');
  const queued = {id: 'pending', role: 'queued', text: 'follow up'};
  reads[1].resolve({...active, messages: [...active.messages, queued], stream: 'live', working: true});
  await Promise.resolve();
  const controls = store.getLayoutSnapshot();
  store.refetch('b');
  push(store, append('live', 0, ' second'));
  flushFrame();
  assert.equal(store.getLayoutSnapshot(), controls);
  assert.deepEqual(store.getSnapshot().data!.messages.map(row => row.text), ['first second', 'follow up']);
  store.select('b');
  assert.equal(store.getSnapshot().data, undefined);
  reads[2].resolve(transcript('after delivery'));
  await Promise.resolve();
  assert.equal(store.getSnapshot().data!.messages[0].text, 'after delivery');
});

test('old operation responses cannot acknowledge a send or repopulate a removed transcript', async () => {
  const {store, reads, shown} = transcripts();
  store.select('a');
  store.refetch('a', false);
  store.refetch('a');
  reads[0].resolve(transcript('before send'));
  await Promise.resolve();
  assert.equal(shown(), undefined);

  reads[1].resolve(transcript('sent'));
  await Promise.resolve();
  assert.equal(shown(), 'sent');
  assert.equal(store.getSnapshot().revalidating, undefined);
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
  store.select('a');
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
  store.select('large');
  reads[0].resolve(transcript('x'.repeat(4_000_000)));
  await Promise.resolve();
  store.select('other');
  store.select('large');
  assert.equal(shown(), undefined);
  assert.equal(reads[2].id, 'large');
});

test('the first text in each streamed row is immediate; later fragments batch without replacing other rows', async () => {
  const {store, reads, flushFrame} = transcripts();
  const user = {id: 'user', role: 'user', text: 'prompt'};
  const queued = {id: 'queued', role: 'queued', text: 'next prompt'};
  store.select('a');
  reads[0].resolve({...transcript(''), stream: 'live', messages: [user, queued], working: true});
  await Promise.resolve();

  push(store, append('live', 0, '  First'), append('live', 1, ' second'), append('live', 2, 'Think', 'reply', 'reasoning'));
  const immediate = store.getSnapshot().data!;
  assert.deepEqual(immediate.messages.map(({role, text}) => [role, text]), [
    ['user', 'prompt'], ['assistant', '  First'], ['reasoning', 'Think'], ['queued', 'next prompt'],
  ]);
  assert.deepEqual(immediate.messages[2].activity, {kind: 'thought', label: 'Thinking…', status: 'streaming', durationMs: null});
  assert.deepEqual(immediate.composerActivity, {kind: 'thinking'});
  push(store, append('live', 3, ' third'));
  assert.equal(store.getSnapshot().data, immediate);

  flushFrame();
  const messages = store.getSnapshot().data!.messages;
  assert.equal(messages[1].text, '  First second third');
  assert.equal(immediate.messages[1].text, '  First');
  assert.equal(messages[0], user);
  assert.equal(messages[2], immediate.messages[2]);
  assert.equal(messages[3], queued);
  assert.equal(reads.length, 1);
});

test('the chat receives appends without invalidating controls until layout or activity changes', async () => {
  const {store, reads, flushFrame} = transcripts();
  store.select('a');
  reads[0].resolve({...transcript('first'), stream: 'live', working: true});
  await Promise.resolve();
  const initial = store.getLayoutSnapshot();
  push(store, append('live', 0, ' second'));
  flushFrame();
  assert.equal(store.getSnapshot().streamingId, 'reply');
  assert.equal(store.getSnapshot().data!.messages[0].text, 'first second');
  assert.equal(store.getLayoutSnapshot(), initial);
  push(store, append('live', 1, 'reason', 'thought', 'reasoning'));
  assert.equal(store.getLayoutSnapshot().data!.composerActivity?.kind, 'thinking');
  assert.equal(store.getSnapshot().streamingId, undefined);
  store.refresh();
  reads[1].resolve(transcript('final'));
  await Promise.resolve();
  assert.equal(store.getLayoutSnapshot().data!.working, false);
  assert.equal(store.getSnapshot().data!.messages[0].text, 'final');
});

test('snapshot reconciliation uses only its own early deltas and accepts a new cursor even when the projection is unchanged', async () => {
  const {store, reads, shown, flushFrame} = transcripts();
  store.select('a');
  push(store, append('live-1', 0, ' world'));
  const base = {...transcript('Hello'), stream: 'live-1', working: true};
  reads[0].resolve(base);
  await Promise.resolve();
  assert.equal(shown(), 'Hello world');

  store.refresh();
  push(store, append('live-1', 1, ' old'));
  const message = store.getSnapshot().data!.messages[0];
  reads[1].resolve({...base, messages: [{...message}], stream: 'live-2'});
  await Promise.resolve();
  assert.equal(store.getSnapshot().data!.messages[0], message);

  push(store, append('live-1', 2, ' late'));
  push(store, append('live-1', 3, ' later'), append('live-2', 0, '!'));
  flushFrame();
  assert.equal(shown(), 'Hello world!');
  assert.equal(reads.length, 2);
});

test('a delta gap triggers a snapshot immediately without rendering part of the broken batch or the pending frame', async () => {
  const {store, reads, shown, pendingFrames, flushFrame} = transcripts();
  store.select('a');
  reads[0].resolve({...transcript('A'), stream: 'live-1'});
  await Promise.resolve();
  push(store, append('live-1', 0, 'B'));
  push(store, append('live-1', 1, 'Thought', 'thought', 'reasoning'), append('live-1', 3, 'D'));
  assert.equal(reads.length, 2);
  assert.equal(pendingFrames.size, 0);
  flushFrame();
  assert.deepEqual(store.getSnapshot().data?.messages, transcript('A').messages);

  push(store, append('live-2', 0, '!'));
  reads[1].resolve({...transcript('ABCD'), stream: 'live-2'});
  await Promise.resolve();
  assert.equal(shown(), 'ABCD!');
});

test('a gap in an early batch also recovers, without publishing the incomplete append', async () => {
  const {store, reads, shown} = transcripts();
  store.select('a');
  push(store, append('live-1', 1, 'missing the first fragment'));
  reads[0].resolve({...transcript('before gap'), stream: 'live-1'});
  await Promise.resolve();
  assert.equal(shown(), 'before gap');
  assert.equal(reads.length, 2);
  reads[1].resolve({...transcript('recovered'), stream: 'live-2'});
  await Promise.resolve();
  assert.equal(shown(), 'recovered');
});

test('live structural updates start immediately from idle and supersede early deltas while coalescing pending reads', async () => {
  const {store, reads} = transcripts();
  store.select('a');
  const idle = {...transcript('history'), stream: 'idle'};
  reads[0].resolve(idle);
  await Promise.resolve();

  const structural = {resync: false, changed: ['a'], removed: []};
  store.invalidate(structural);
  assert.equal(reads.length, 2);
  push(store, append('live-1', 0, 'obsolete', 'thought', 'reasoning'));
  store.invalidate(structural);
  store.invalidate(structural);
  assert.equal(reads.length, 2);
  reads[1].resolve({...idle, stream: 'live-1', working: true});
  await Promise.resolve();
  assert.deepEqual(store.getSnapshot().data?.messages, idle.messages);
  assert.equal(reads.length, 3);

  push(store, append('live-2', 0, 'current', 'thought', 'reasoning'));
  const composerActivity = {kind: 'tool', detail: 'read'} as const;
  reads[2].resolve({...idle, stream: 'live-2', working: true, composerActivity});
  await Promise.resolve();
  assert.equal(store.getSnapshot().data?.messages[1].text, 'current');
  assert.equal(store.getSnapshot().data?.composerActivity, composerActivity);
  assert.equal(reads.length, 3);
});

test('switching retains already delivered text in cache, cancels the frame, and invalidates that cache on new pushes', async () => {
  const {store, reads, shown, pendingFrames, flushFrame} = transcripts();
  store.select('a');
  reads[0].resolve({...transcript('part'), stream: 'live'});
  await Promise.resolve();
  push(store, append('live', 0, 'ial'));
  store.select('b');
  reads[1].resolve(transcript('other'));
  await Promise.resolve();
  assert.equal(pendingFrames.size, 0);
  flushFrame();
  assert.equal(shown(), 'other');
  assert.equal(store.getCached('a')?.data?.messages[0].text, 'partial');

  push(store, append('live', 1, ' update'));
  assert.equal(reads.length, 2);
  assert.equal(store.getCached('a'), undefined);
  store.select('a');
  assert.equal(shown(), undefined);
  reads[2].resolve({...transcript('partial update'), stream: 'next'});
  await Promise.resolve();
  assert.equal(shown(), 'partial update');

  store.select('b');
  store.select('a');
  assert.equal(shown(), 'partial update');
  push(store, append('pending snapshot', 0, ' more'));
  store.select('b');
  assert.equal(store.getCached('a'), undefined);
});

test('a newer token observed during a read triggers recovery instead of replaying an older snapshot stream', async () => {
  const {store, reads, shown} = transcripts();
  store.select('a');
  push(store, append('older', 0, ' old'), append('newer', 0, ' new'));
  reads[0].resolve({...transcript('base'), stream: 'older'});
  await Promise.resolve();
  assert.equal(shown(), 'base');
  assert.equal(reads.length, 2);
  reads[1].resolve({...transcript('base old new'), stream: 'fresh'});
  await Promise.resolve();
  assert.equal(shown(), 'base old new');
});
