import assert from 'node:assert/strict';
import {mkdirSync, mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import type {TestContext} from 'node:test';
import {test} from 'node:test';
import base from './imports.json';
import type {Policy} from './imports.ts';
import {scan} from './scan.ts';

const renderer = 'desktop/features/alpha/renderer';
const shared = 'desktop/features/beta/shared';
const host = 'desktop/features/beta/host';
const path = `${renderer}/index.ts`;

function fixture(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), 'omgui-imports-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  const policy: Policy = {...base, allow: {}};
  function check(files: Record<string, string>) {
    return scan(Object.keys(files), path => files[path], {comments: false, policy, root});
  }
  return {check, policy, root};
}

test('a whitelist entry cannot override layers', t => {
  const {check, policy} = fixture(t);
  policy.allow[renderer] = [host];
  const files = {
    [path]: "import type {A} from '../../beta/host/api';\nimport '../../beta/host/api';",
    [`${host}/api/index.ts`]: '',
  };
  const {problems} = check(files);
  assert.deepEqual(problems.map(([p, line]) => [p, line]), [[path, 1], [path, 2]]);
  assert.ok(problems.every(([, , message]) => message.includes('renderer cannot import host')));
  policy.typeOnlyAcross = [['renderer', 'host']];
  assert.deepEqual(check(files).problems, problems.slice(1));
});

test('runtime packages allow type imports and tests only', t => {
  const {check} = fixture(t);
  const file = `${shared}/model.ts`;
  const {problems} = check({
    [file]: `import {readFile} from 'node:fs';
import type {BrowserWindow} from 'electron';
export type {WebContents} from 'electron';
import {type Stats, type Dir} from 'fs';
export {type Dirent} from 'node:fs';
type FileHandle = import('node:fs/promises').FileHandle;
import fs, {type Stats} from 'fs';
export {type Dirent, realpath as resolve} from 'fs/promises';
import {} from 'electron';`,
    [`${shared}/model.test.ts`]: "import 'node:fs'; require('electron');",
  });
  assert.deepEqual(problems, [
    [file, 1, "shared cannot import runtime package 'node:fs'"],
    [file, 7, "shared cannot import runtime package 'fs'"],
    [file, 8, "shared cannot import runtime package 'fs/promises'"],
    [file, 9, "shared cannot import runtime package 'electron'"],
  ]);
});

test('only test files can use driver helpers from the renderer', t => {
  const {root, check} = fixture(t);
  mkdirSync(join(root, 'tooling/driver'), {recursive: true});
  writeFileSync(join(root, 'tooling/driver/helper.mjs'), '');
  const source = "import '../../../../tooling/driver/helper.mjs';";
  const {problems} = check({[path]: source, [`${renderer}/index.test.ts`]: source});
  assert.deepEqual(problems, [
    [path, 1, `${renderer} cannot import tooling/driver: '../../../../tooling/driver/helper.mjs' (not in allow)`],
    [path, 1, "renderer cannot import verify: '../../../../tooling/driver/helper.mjs' (tooling/driver)"],
  ]);
});

test('cross-feature edges must be listed', t => {
  const {check, policy} = fixture(t);
  const files = {[path]: "import '../../beta/shared/model';", [`${shared}/model.ts`]: ''};
  const {problems, observed} = check(files);
  assert.deepEqual(observed, new Map([[renderer, new Set([shared])]]));
  assert.deepEqual(problems, [[path, 1, `${renderer} cannot import ${shared}: '../../beta/shared/model' (not in allow)`]]);
  policy.allow[renderer] = ['desktop/features/*/shared'];
  assert.deepEqual(check(files), {problems: [], observed});
});

test('same-feature imports require layers but no whitelist', t => {
  const {check} = fixture(t);
  const model = 'desktop/features/alpha/shared/model.ts';
  const {problems, observed} = check({
    [`${renderer}/view.tsx`]: "import '../shared/model';",
    [model]: "import '../renderer/view';",
  });
  assert.deepEqual(problems, [[model, 1, `shared cannot import renderer: '../renderer/view' (${renderer})`]]);
  assert.deepEqual(observed, new Map());
});

test('missing relative targets and unowned files fail', t => {
  const {check} = fixture(t);
  assert.deepEqual(check({[path]: "import './missing';", 'desktop/missing.ts': ''}).problems, [
    [path, 1, "import does not resolve: './missing'"],
    ['desktop/missing.ts', 1, 'file is outside every module; add it to tooling/lint/imports.json'],
  ]);
});

test('dynamic imports, requires and literal URLs use syntax, not JSX text', t => {
  const {check} = fixture(t);
  const source = `${renderer}/index.tsx`;
  const {problems} = check({[source]: `const component = <a>require('./jsx-text')</a>;
await import(\`./dynamic\`);
require('./commonjs');
new URL('asset.css?raw#section', import.meta.url);
tsImport('./loaded.ts', import.meta.url);
import legacy = require('./legacy');
await import(variable);
new URL('./ignored', other.url);
tsImport('./ignored-too', other.url);`});
  assert.deepEqual(problems, ['./dynamic', './commonjs', 'asset.css?raw#section', './loaded.ts', './legacy']
    .map((specifier, i) => [source, i + 2, `import does not resolve: '${specifier}'`]));
});

test('directory imports and repository fixtures resolve on disk', t => {
  const {check, root} = fixture(t);
  mkdirSync(join(root, host), {recursive: true});
  mkdirSync(join(root, 'crates/demo'), {recursive: true});
  writeFileSync(join(root, 'crates/demo/fixture.json'), '{}');
  const {problems, observed} = check({[path]: `new URL('../../beta/host/', import.meta.url);
import '../../../../crates/demo/fixture';
new URL('../../../../crates/missing/', import.meta.url);`});
  assert.deepEqual(problems.filter(([, , msg]) => !msg.includes('not in allow')), [
    [path, 1, `renderer cannot import host: '../../beta/host/' (${host})`],
    [path, 3, "import does not resolve: '../../../../crates/missing/'"],
  ]);
  assert.deepEqual(observed, new Map([[renderer, new Set([host])]]));
});

test('a comment violation does not hide an import violation in the same file', t => {
  const {root, policy} = fixture(t);
  const result = scan([path], () => "// note\nimport 'node:fs';", {comments: true, policy, root});
  assert.deepEqual(result.problems, [[path, 1, 'comment: // note'], [path, 2, "renderer cannot import runtime package 'node:fs'"]]);
});
