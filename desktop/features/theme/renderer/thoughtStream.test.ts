import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {TranscriptActivity} from '../../../app/shared/api';
import {thoughtStreamMode, visibleActivity} from './thoughtStream';

test('older snapshots and unknown theme values keep native disclosure behavior', () => {
  const snapshots: (Record<string, string> | undefined)[] = [undefined, {}, {'chat.thought_stream': 'unknown'}];
  for (const values of snapshots) {
    const mode = thoughtStreamMode(values);
    assert.equal(mode, 'omgui');
    assert.equal(visibleActivity(mode, 'reasoning'), undefined);
  }
});

test('unstructured transcript text is inspectable without inventing missing execution details', () => {
  for (const mode of ['omp', 'codex'] as const) {
    assert.equal(visibleActivity(mode, 'reasoning')?.kind, 'thought');
    const tool = visibleActivity(mode, 'tool');
    assert.equal(tool?.kind, 'tool');
    assert.equal(tool?.status, null);
    assert.equal(tool?.durationMs, null);
    assert.equal(visibleActivity(mode, 'assistant'), undefined);
  }
});

test('Claude hides ordinary activity but keeps decisions, failures, and interruptions inspectable', () => {
  const mode = thoughtStreamMode({'chat.thought_stream': 'claude'});
  const call: TranscriptActivity = {kind: 'command', label: 'Check', durationMs: null, status: 'running'};
  assert.equal(visibleActivity(mode, 'tool', call), null);
  assert.equal(visibleActivity(mode, 'reasoning'), null);
  for (const status of ['error', 'cancelled', 'awaiting-approval', 'denied'] as const) {
    const event = {...call, status};
    assert.equal(visibleActivity(mode, 'tool', event), event);
  }
  for (const role of ['user', 'assistant', 'system', 'irc', 'jam']) assert.equal(visibleActivity(mode, role), undefined);
});
