import assert from 'node:assert/strict';
import test from 'node:test';
import {hasOmpModelChoice, missingOmpDefault} from './draftModel';

test('only the omp probe diagnosing a missing default blocks the default launch', () => {
  const diagnostic = 'omp RPC connection failed: the harness exited (exit status: 1): No default model selected. Use /login…';
  assert.equal(missingOmpDefault('omp', diagnostic), true);
  assert.equal(missingOmpDefault('codex', diagnostic), false);
  assert.equal(missingOmpDefault('omp', 'Timed out reading the model catalog'), false);
  assert.equal(missingOmpDefault('omp', null), false);
});

test('a role or provider-qualified model replaces the missing default; permission changes do not', () => {
  for (const choice of [undefined, {permission: 'always-ask'}, {model: 'local'}, {model: '/local'}, {model: 'provider/'}]) {
    assert.equal(hasOmpModelChoice(choice), false);
  }
  assert.equal(hasOmpModelChoice({model: 'provider/local/model'}), true);
  assert.equal(hasOmpModelChoice({role: 'review'}), true);
});
