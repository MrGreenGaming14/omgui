import assert from 'node:assert/strict';
import {mkdirSync, mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import {test} from 'node:test';
import {graphHealth} from './graph-health.ts';

test('graph health collapses layers before counting feature cycles and distinct reverse dependents', t => {
  const root = mkdtempSync(join(tmpdir(), 'omgui-graph-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  const files = {
    'features/a/shared/api.ts': 'export type A = string;',
    'features/b/shared/api.ts': 'export type B = string;',
    'features/a/renderer/view.ts': "import type {B} from '../../b/shared/api';",
    'features/b/host/run.ts': "import type {A} from '../../a/shared/api';",
    'features/c/host/run.ts': "import '../../a/shared/api'; import '../../../app/host/api';",
    'features/d/shared/api.ts': 'export type D = number;',
    'features/d/shared/api.test.ts': "import '../../b/shared/api';",
    'app/host/api.ts': 'export const host = 1;',
    'app/host/main.ts': "import '../../features/a/shared/api'; import '../../features/c/host/run';",
  };
  for (const [path, text] of Object.entries(files)) {
    const file = join(root, 'desktop', path);
    mkdirSync(dirname(file), {recursive: true});
    writeFileSync(file, text);
  }
  assert.deepEqual(graphHealth(root).typescript, {
    featureCycleCount: 1, cycles: [['a', 'b']], max: 3, median: 2,
    features: [{name: 'a', revTrans: 3}, {name: 'b', revTrans: 3}, {name: 'c', revTrans: 1}, {name: 'd', revTrans: 0}],
  });
});
