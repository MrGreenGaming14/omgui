import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {Transcript, TranscriptActivityPreview} from '../shared/api';
import {latestToolPreviewId, sameTranscript} from './transcriptModel';

function call(id: string, preview: TranscriptActivityPreview, status: 'pending' | 'running' | 'done'): Transcript['messages'][number] {
  return {id, role: 'tool', text: '', activity: {kind: 'tool', label: id, status, durationMs: null, preview}};
}

test('transcript polling does not discard input, output, path or start changes on an existing call', () => {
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

test('transcript polling preserves todo-only updates and clears', () => {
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

test('transcript polling preserves OMP inventory-only updates and clears', () => {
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

test('a pending edit or write takes over the default preview without a start time', () => {
  const command = call('command', {kind: 'command', input: 'pwd', output: '/tmp'}, 'done');
  const edit = call('edit', {kind: 'edit', input: '-old\n+new', output: ''}, 'pending');
  const write = call('write', {kind: 'write', input: 'Title', output: ''}, 'pending');
  const read = {id: 'read', role: 'tool', text: 'File content'};
  const answer = {id: 'answer', role: 'assistant', text: 'Working on it…'};
  assert.equal(latestToolPreviewId([command, read, answer], true), 'command');
  assert.equal(latestToolPreviewId([command, edit, read], true), 'edit');
  assert.equal(latestToolPreviewId([command, edit, write], true), 'write');
});

test('a later queued or approval-blocked command does not obscure a command already producing output', () => {
  const active = call('active', {kind: 'command', input: 'printf first', output: 'first\n'}, 'running');
  const edit = call('edit', {kind: 'edit', input: '-old\n+new', output: ''}, 'pending');
  const preview = {kind: 'command', input: 'printf second', output: ''} as const;
  for (const status of ['pending', 'awaiting-approval'] as const) {
    const queued: Transcript['messages'][number] = {
      id: 'queued', role: 'tool', text: '',
      activity: {kind: 'command', label: 'queued', status, durationMs: null, preview},
    };
    assert.equal(latestToolPreviewId([active, queued], true), 'active');
    assert.equal(latestToolPreviewId([active, edit, queued], true), 'edit');
    assert.equal(latestToolPreviewId([active, queued], false), 'queued');
    assert.equal(latestToolPreviewId([queued], true), 'queued');
  }
});
