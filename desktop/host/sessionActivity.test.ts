import assert from 'node:assert/strict';
import {test} from 'node:test';
import {agentTranscriptPreview} from './sessionActivity';

test('transcript preview keeps the last five lines across messages in reading order', () => {
  assert.equal(agentTranscriptPreview([
    {id: '1', role: 'user', text: 'old\r\none\r\ntwo\r\n'},
    {id: '2', role: 'assistant', text: 'three\n\nfive\n'},
    {id: '3', role: 'assistant', text: ''},
  ]), 'one\ntwo\nthree\n\nfive');
});

test('transcript preview can start within the latest message', () => {
  assert.equal(agentTranscriptPreview([
    {id: '1', role: 'assistant', text: 'old\n1\n2\n3\n4\n5'},
  ]), '1\n2\n3\n4\n5');
});

test('short transcripts include textless activity labels and omit missing messages', () => {
  assert.equal(agentTranscriptPreview([]), '');
  assert.equal(agentTranscriptPreview([
    {id: '1', role: 'user', text: 'Check the build'},
    {id: '2', role: 'tool', text: '', activity: {
      kind: 'command', label: 'npm run build', status: 'running', durationMs: null,
    }},
  ]), 'Check the build\nnpm run build');
});
