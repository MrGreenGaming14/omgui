import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {TranscriptActivity} from '../../../app/shared/api';
import {thoughtStreamMode, thoughtStreams} from './thoughtStream';

test('older snapshots and unknown theme values keep native disclosure behavior', () => {
  const snapshots: (Record<string, string> | undefined)[] = [undefined, {}, {'chat.thought_stream': 'unknown'}];
  for (const values of snapshots) {
    const mode = thoughtStreamMode(values);
    assert.equal(mode, 'omgui');
    assert.equal(thoughtStreams[mode].show('reasoning'), undefined);
  }
});

test('unstructured transcript text is inspectable without inventing missing execution details', () => {
  for (const mode of ['omp', 'codex'] as const) {
    assert.equal(thoughtStreams[mode].show('reasoning')?.kind, 'thought');
    const tool = thoughtStreams[mode].show('tool');
    assert.equal(tool?.kind, 'tool');
    assert.equal(tool?.status, null);
    assert.equal(tool?.durationMs, null);
    assert.equal(thoughtStreams[mode].show('assistant'), undefined);
  }
});

test('Claude hides ordinary activity but keeps decisions, failures, and interruptions inspectable', () => {
  const mode = thoughtStreamMode({'chat.thought_stream': 'claude'});
  const call: TranscriptActivity = {kind: 'command', label: 'Check', durationMs: null, status: 'running'};
  assert.equal(thoughtStreams[mode].show('tool', call), null);
  assert.equal(thoughtStreams[mode].anchorPolicy.show('tool', call), call);
  assert.equal(thoughtStreams[mode].show('reasoning'), null);
  for (const status of ['error', 'cancelled', 'awaiting-approval', 'denied'] as const) {
    const event = {...call, status};
    assert.equal(thoughtStreams[mode].show('tool', event), event);
  }
  for (const role of ['user', 'assistant', 'system', 'irc', 'jam']) assert.equal(thoughtStreams[mode].show(role), undefined);
});
