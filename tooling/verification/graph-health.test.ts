import assert from 'node:assert/strict';
import {mkdirSync, mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import {test} from 'node:test';
import {graphHealth} from './graph-health.ts';

test('implementation edits and high fan-in API edits have separate Rust rebuild bounds', t => {
  const root = mkdtempSync(join(tmpdir(), 'omgui-graph-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  mkdirSync(join(root, 'desktop'));
  writeFileSync(join(root, 'desktop/tsconfig.json'), '{"files":[],"references":[]}');
  writeFileSync(join(root, 'Cargo.toml'), '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n');
  for (const [name, dependency] of [['omgui-core-api', ''], ['omgui-core', 'omgui-core-api'], ['omgui-client', 'omgui-core']]) {
    const dir = join(root, 'crates', name);
    mkdirSync(join(dir, 'src'), {recursive: true});
    writeFileSync(join(dir, 'src/lib.rs'), '');
    writeFileSync(join(dir, 'Cargo.toml'), `[package]\nname = "${name}"\nversion = "0.1.0"\n` +
      (dependency ? `[dependencies]\n${dependency} = { path = "../${dependency}" }\n` : ''));
  }
  const {rust} = graphHealth(root);
  assert.deepEqual(rust.implementations, {max: 1, median: 0.5});
  assert.deepEqual(rust.apis, {max: 2, median: 2});
  assert.equal(rust.implementationEdges, 1);
});

test('feature cycles collapse layers, but rebuilds follow project references through distinct consumers', t => {
  const root = mkdtempSync(join(tmpdir(), 'omgui-graph-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  const files = {
    'features/a/shared/api.ts': 'export type A = string;',
    'features/b/shared/api.ts': 'export type B = string;',
    'features/a/renderer/view.ts': "import type {B} from '../../b/shared/api';",
    'features/b/host/run.ts': "import type {A} from '../../a/shared/api';",
    'features/c/host/run.ts': "import '../../a/shared/api'; import '../../../app/host/api';",
    'features/d/shared/api.ts': 'export type D = number;',
    'features/d/shared/api.test.ts': "import '../../b/shared/api'; import '../../b/host/run';",
    'app/host/api.ts': 'export const host = 1;',
    'app/host/main.ts': "import '../../features/a/shared/api'; import '../../features/c/host/run';",
  };
  for (const [path, text] of Object.entries(files)) {
    const file = join(root, 'desktop', path);
    mkdirSync(dirname(file), {recursive: true});
    writeFileSync(file, text);
  }
  const projects: Record<string, [string, string[]]> = {
    'a-api': ['features/a/shared/api.ts', []],
    'b-api': ['features/b/shared/api.ts', []],
    a: ['features/a/renderer/view.ts', ['b-api']],
    b: ['features/b/host/run.ts', ['a-api']],
    c: ['features/c/host/run.ts', ['a-api', 'shared']],
    d: ['features/d/shared/api.ts', []],
    shared: ['app/host/api.ts', []],
    app: ['app/host/main.ts', ['a-api', 'c']],
    tests: ['features/d/shared/api.test.ts', ['b-api', 'b']],
  };
  for (const [name, [file, dependencies]] of Object.entries(projects)) {
    writeFileSync(join(root, 'desktop', `${name}.json`), JSON.stringify({
      files: [file], references: dependencies.map(dep => ({path: `./${dep}.json`})),
    }));
  }
  writeFileSync(join(root, 'desktop', 'tsconfig.json'), JSON.stringify({
    files: [], references: Object.keys(projects).map(name => ({path: `./${name}.json`})),
  }));
  assert.deepEqual(graphHealth(root).typescript, {
    featureCycleCount: 1, cycles: [['a', 'b']], max: 4, median: 1.5,
    features: [
      {name: 'a', revTrans: 4, projects: [
        {project: 'a-api.json', direct: 3, revTrans: 4}, {project: 'a.json', direct: 0, revTrans: 0},
      ]},
      {name: 'b', revTrans: 2, projects: [
        {project: 'b-api.json', direct: 2, revTrans: 2}, {project: 'b.json', direct: 1, revTrans: 1},
      ]},
      {name: 'c', revTrans: 1, projects: [{project: 'c.json', direct: 1, revTrans: 1}]},
      {name: 'd', revTrans: 0, projects: [{project: 'd.json', direct: 0, revTrans: 0}]},
    ],
  });
});
