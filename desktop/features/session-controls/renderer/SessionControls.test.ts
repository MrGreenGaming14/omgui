import assert from 'node:assert/strict';
import {test} from 'node:test';
import '../../../../tooling/driver/stylesheets.mjs';

test('consuming an older launch cannot clear a replacement role or another project’s draft', async () => {
  const {applyModelChoice, sessionLaunchChoices, clearSessionLaunchChoices} = await import('./SessionControls');
  const draft = {session: null, harness: 'omp', project: 'first'};
  await applyModelChoice(draft, {kind: 'model', value: 'model-a'});
  const consumed = sessionLaunchChoices('omp', 'first');
  assert.deepEqual(consumed, {model: 'model-a'});
  await applyModelChoice({...draft, project: 'second'}, {kind: 'model', value: 'model-b'});
  await applyModelChoice(draft, {kind: 'role', value: 'reviewer'});
  clearSessionLaunchChoices('omp', consumed, 'first');
  const replacement = sessionLaunchChoices('omp', 'first');
  assert.deepEqual(replacement, {role: 'reviewer'});
  clearSessionLaunchChoices('omp', replacement, 'first');
  assert.equal(sessionLaunchChoices('omp', 'first'), undefined);
  assert.deepEqual(sessionLaunchChoices('omp', 'second'), {model: 'model-b'});
});
