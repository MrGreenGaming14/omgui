import assert from 'node:assert/strict';
import {mkdirSync, mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test, type TestContext} from 'node:test';
import {models} from './models.ts';

function fixture(t: TestContext, files: string[]) {
  const root = mkdtempSync(join(tmpdir(), 'omgui-models-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  mkdirSync(join(root, 'formal'));
  for (const file of files) writeFileSync(join(root, 'formal', file), '');
  return root;
}

test('standalone proofs and paired state machines run once in filename order', t => {
  const root = fixture(t, ['Queue.tla', 'Queue.cfg', 'Flow.lean', 'Flow.cfg', 'Flow.tla', 'Tree.lean', 'Tree.lean.bak']);
  assert.deepEqual(models(root), [
    {id: 'formal.flow-lean', file: 'formal/Flow.lean'},
    {id: 'formal.flow-tla', file: 'formal/Flow.tla', config: 'formal/Flow.cfg'},
    {id: 'formal.queue-tla', file: 'formal/Queue.tla', config: 'formal/Queue.cfg'},
    {id: 'formal.tree-lean', file: 'formal/Tree.lean'},
  ]);
});

test('orphan configurations and specifications identify the missing sibling', t => {
  const config = fixture(t, ['Flow.cfg', 'Flow.lean']);
  const spec = fixture(t, ['Tree.tla']);
  assert.throws(() => models(config), /Flow\.cfg requires formal\/Flow\.tla/);
  assert.throws(() => models(spec), /Tree\.tla requires formal\/Tree\.cfg/);
});
