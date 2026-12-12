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

test('launch choices distinguish model roles, effort and chat mode', () => {
  const choices = {role: 'review', effort: 'high', mode: 'plan', permission: 'always-ask'};
  assert.deepEqual(parseSessionLaunchChoices(choices), choices);
  assert.throws(() => parseSessionLaunchChoices({role: 'review', model: 'vendor/default'}), TypeError);
  assert.throws(() => parseSessionLaunchChoices({mode: 'yolo'}), /Unknown chat mode/);
  assert.throws(() => parseSessionLaunchChoices({effort: 'high\0'}), /Invalid effort/);
  assert.throws(() => parseSessionLaunchChoices({permission: 'yolo\0'}), TypeError);
  assert.throws(() => parseSessionLaunchChoices({model: 'é'.repeat(257)}), TypeError);
});

test('a project context can be supplied only for a draft catalog', () => {
  assert.deepEqual(target.parse([null, 'omp', true, 'Orchard']), [null, 'omp', true, 'Orchard']);
  assert.throws(() => target.parse(['worker-1', null, true, 'Orchard']), /Invalid session controls target/);
  assert.throws(() => target.parse([null, 'omp', true, 'bad\0name']), /Invalid project name/);
});

test('a model effort is not parsed as a chat mode or permission', () => {
  assert.deepEqual(set.parse(['worker-1', {kind: 'effort', value: 'medium'}]), ['worker-1', {kind: 'effort', value: 'medium'}]);
  assert.deepEqual(set.parse(['worker-1', {kind: 'mode', value: 'plan'}]), ['worker-1', {kind: 'mode', value: 'plan'}]);
  assert.throws(() => set.parse(['worker-1', {kind: 'mode', value: 'medium'}]), /Unknown chat mode/);
});
