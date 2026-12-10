import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseSessionLaunchChoices, sessionControlsRequests} from './sessionControls';

const target = sessionControlsRequests.sessionControls;
const set = sessionControlsRequests.sessionControlsSet;

test('a saved-session change cannot supply a harness or spoof a delegation ceiling', () => {
  assert.deepEqual(set.parse(['worker-1', {kind: 'permission', value: 'yolo'}]), ['worker-1', {kind: 'permission', value: 'yolo'}]);
  assert.throws(() => set.parse(['worker-1', {kind: 'permission', value: 'yolo', delegatedAccess: 'full'}]), TypeError);
  assert.throws(() => set.parse(['worker-1', 'omp', {kind: 'permission', value: 'yolo'}]), TypeError);
  assert.throws(() => set.parse(['../worker-1', {kind: 'permission', value: 'yolo'}]), TypeError);
  assert.throws(() => target.parse([null, null, true]), TypeError);
  assert.throws(() => target.parse(['worker-1', null, 'true']), TypeError);
});

test('draft role selection cannot smuggle a concrete model or an effort override', () => {
  assert.deepEqual(parseSessionLaunchChoices({role: 'review', permission: 'always-ask'}), {role: 'review', permission: 'always-ask'});
  assert.throws(() => parseSessionLaunchChoices({role: 'review', model: 'vendor/default'}), TypeError);
  assert.throws(() => parseSessionLaunchChoices({role: 'review', effort: 'high'}), TypeError);
  assert.throws(() => parseSessionLaunchChoices({permission: 'yolo\0'}), TypeError);
  assert.throws(() => parseSessionLaunchChoices({model: 'é'.repeat(257)}), TypeError);
});
