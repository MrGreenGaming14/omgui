import assert from 'node:assert/strict';
import {test} from 'node:test';
import {agentTranscriptPreview} from './sessionActivity';

test('transcript preview keeps the last five lines across messages in reading order', () => {
  assert.deepEqual(agentTranscriptPreview([
    {id: '1', role: 'user', text: 'old\r\none\r\ntwo\r\n'},
    {id: '2', role: 'assistant', text: 'three\n\nfive\n'},
    {id: '3', role: 'assistant', text: ''},
  ]), [
    {id: '1', role: 'user', text: 'one\ntwo'},
    {id: '2', role: 'assistant', text: 'three\n\nfive'},
  ]);
});

test('transcript preview can start within the latest message', () => {
  assert.deepEqual(agentTranscriptPreview([
    {id: '1', role: 'assistant', text: 'old\n1\n2\n3\n4\n5'},
  ]), [{id: '1', role: 'assistant', text: '1\n2\n3\n4\n5'}]);
});

test('short transcripts include textless activity labels and omit missing messages', () => {
  assert.deepEqual(agentTranscriptPreview([]), []);
  assert.deepEqual(agentTranscriptPreview([
    {id: '1', role: 'user', text: 'Check the build'},
    {id: '2', role: 'tool', text: '', activity: {
      kind: 'command', label: 'npm run build', status: 'running', durationMs: null,
    }},
  ]), [
    {id: '1', role: 'user', text: 'Check the build'},
    {id: '2', role: 'tool', text: 'npm run build'},
  ]);
});

test('a plain search result is one expandable row without losing its first lines or status', () => {
  const search = {id: 'search', role: 'tool', text: 'one\ntwo\nthree\nfour\nfive\nsix',
    activity: {kind: 'search', label: 'Search files', status: 'streaming', durationMs: null}} as const;
  assert.deepEqual(agentTranscriptPreview([
    {id: 'before', role: 'assistant', text: 'old\nkeep\nthese\nfour\nlines'}, search,
  ]), [{id: 'before', role: 'assistant', text: 'keep\nthese\nfour\nlines'}, search]);
});

test('command output, edits and writes remain inspectable within the five-line tail', () => {
  const tools = [
    {kind: 'command', input: 'npm test', output: 'running\nok'},
    {kind: 'edit', path: 'main.ts', input: '-old\n+new', output: 'Patched main.ts'},
    {kind: 'write', path: 'log.txt', input: 'one\ntwo', output: 'Saved log.txt'},
  ] as const;
  const messages = tools.map(preview => ({
    id: preview.kind, role: 'tool', text: `${preview.input}\n${preview.output}`,
    activity: {kind: preview.kind === 'command' ? 'command' as const : 'file' as const,
      label: preview.kind, status: 'done' as const, durationMs: 10, preview},
  }));
  assert.deepEqual(agentTranscriptPreview([
    {id: 'before', role: 'assistant', text: 'old\nkeep this'},
    ...messages,
    {id: 'after', role: 'assistant', text: 'Done'},
  ]), [
    {id: 'before', role: 'assistant', text: 'keep this'},
    ...messages.map(message => ({...message, text: ''})),
    {id: 'after', role: 'assistant', text: 'Done'},
  ]);
});
