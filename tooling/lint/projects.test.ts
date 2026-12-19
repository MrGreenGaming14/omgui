import assert from 'node:assert/strict';
import {test} from 'node:test';
import {assertProjectReference} from './projectReferences.ts';

test('neither a feature implementation nor a contract can pull in a private feature project', () => {
  for (const from of ['feature.alpha', 'feature.alpha.contracts', 'shared', 'ui']) {
    for (const to of ['feature.beta', 'feature.beta.slots']) {
      assert.throws(() => assertProjectReference(from, to), /references feature implementation/);
    }
    assertProjectReference(from, 'feature.beta.contracts');
  }
  assert.throws(() => assertProjectReference('feature.alpha.contracts', 'feature.alpha'), /feature.alpha.contracts/);
});

test('app projects may consume only wiring and tests cannot reach into another feature', () => {
  const source = 'features/alpha/renderer/onChange.test.ts';
  const internal = 'features/beta/renderer/state.ts';
  assert.throws(() => assertProjectReference('tests', 'feature.beta', source, internal), /feature.beta.contracts/);
  assert.throws(() => assertProjectReference('app', 'feature.beta', 'app/renderer/index.tsx', internal), /feature.beta.contracts/);
  assertProjectReference('tests', 'feature.alpha', source, 'features/alpha/renderer/onChange.ts');
  assertProjectReference('app', 'feature.beta', 'app/renderer/index.tsx', 'features/beta/renderer/wiring.ts');
});
