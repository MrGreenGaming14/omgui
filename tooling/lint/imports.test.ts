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

function fixture(t: TestContext, enforce = false) {
  const previous = process.env.OMGUI_ENFORCE_FEATURE_API;
  process.env.OMGUI_ENFORCE_FEATURE_API = enforce ? '1' : '0';
  t.after(() => {
    if (previous === undefined) delete process.env.OMGUI_ENFORCE_FEATURE_API;
    else process.env.OMGUI_ENFORCE_FEATURE_API = previous;
  });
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

test('report mode counts private imports by module without rejecting allowed edges', t => {
  const {check, policy} = fixture(t);
  const other = 'desktop/features/gamma/renderer';
  policy.allow[renderer] = policy.allow[other] = [shared];
  const reports: string[] = [];
  t.mock.method(console, 'error', (message: string) => reports.push(message));
  const {problems} = check({
    [path]: "import '../../beta/shared/model'; import type {X} from '../../beta/shared/model';",
    [`${other}/view.ts`]: "export {x} from '../../beta/shared/model';",
    [`${shared}/model.ts`]: '',
  });
  assert.deepEqual(problems, []);
  assert.deepEqual(reports, [`[feature API report] feature-api: 3 (${renderer}=2, ${other}=1)`]);
});

test('only a layer api.ts is public, including for dynamic and type imports', t => {
  const {check, policy} = fixture(t, true);
  policy.allow[renderer] = [shared];
  const {problems} = check({
    [path]: `import type {X} from '../../beta/shared/api';
import './private';
import('../../beta/shared/nested/api');
type X = import('../../beta/shared/model').X;
export {x} from '../../beta/shared/api.ts';`,
    [`${renderer}/private.ts`]: '',
    [`${shared}/api.ts`]: "export {x, type X} from './model';",
    [`${shared}/nested/api.ts`]: '',
    [`${shared}/model.ts`]: '',
  });
  assert.deepEqual(problems.map(([, line, message]) => [line, message.split(':')[0]]), [[3, 'feature-api'], [4, 'feature-api']]);
});

test('feature APIs reject wildcard and default exports but private files may use them', t => {
  const {check} = fixture(t, true);
  const exports = `export * from './model';
export type * from './model';
export default class Demo {}
export {x as default} from './model';
export {default as demo, type X} from './model';`;
  const api = `${shared}/api.ts`;
  const {problems} = check({[api]: exports, [`${shared}/private.ts`]: exports, [`${shared}/model.ts`]: ''});
  assert.deepEqual(problems, [1, 2, 3, 4].map(line => [api, line, 'api-named-exports: feature APIs require named exports']));
});

test('API cycles traverse private re-exports and type edges but exclude upstream APIs and local cycles', t => {
  const {check, policy} = fixture(t, true);
  const alpha = `${renderer}/api.ts`;
  const beta = 'desktop/features/beta/renderer';
  const gamma = 'desktop/features/gamma/renderer';
  for (const module of [renderer, beta, gamma]) policy.allow[module] = ['desktop/features/*/renderer'];
  const files = {
    [`${gamma}/api.ts`]: "import '../../alpha/renderer/api';",
    [alpha]: "export {view} from './index';",
    [path]: "import './api'; import '../../beta/renderer/api';",
    [`${beta}/api.ts`]: "export type {View} from '../../alpha/renderer/api';",
  };
  const {problems} = check(files);
  assert.deepEqual(problems.map(([file, , message]) => [file, message.split(':')[0]]), [[alpha, 'api-cycle'], [`${beta}/api.ts`, 'api-cycle']]);
  assert.deepEqual(check({...files, [`${beta}/api.ts`]: ''}).problems, []);
});

test('app shared contracts cannot depend on features and only composition entries can consume their APIs', t => {
  const {check, policy} = fixture(t, true);
  policy.allow['desktop/app/shared'] = policy.allow['desktop/app/renderer'] = [shared];
  const source = "import type {X} from '../../features/beta/shared/api';";
  const {problems} = check({
    'desktop/app/shared/ipc.ts': source,
    'desktop/app/shared/api.ts': 'export type X = string;',
    'desktop/app/renderer/index.tsx': source,
    'desktop/app/renderer/widget.tsx': source,
    [`${shared}/api.ts`]: '',
  });
  assert.deepEqual(problems.map(([file, , message]) => [file, message.split(':')[0]]), [
    ['desktop/app/renderer/widget.tsx', 'app-composition'],
    ['desktop/app/shared/ipc.ts', 'app-shared'],
  ]);
});

test('feature APIs and shared contracts need no legacy allow entries', t => {
  const {check} = fixture(t, true);
  assert.deepEqual(check({
    [path]: `import '../../beta/shared/api';
import '../../../app/shared/request';`,
    [`${shared}/api.ts`]: '',
    'desktop/app/shared/request.ts': '',
  }).problems, []);
});

test('only app entries and tests can use composition, which consumes public shared APIs', t => {
  const {check, policy} = fixture(t, true);
  const composition = 'desktop/app/composition';
  policy.allow[composition] = [shared];
  policy.allow[renderer] = [composition];
  const registry = `${composition}/registry.ts`;
  const source = "import '../../../app/composition/registry';";
  const problems = check({
    [registry]: `import '../../features/beta/shared/api';
import '../../features/beta/shared/private';`,
    [`${shared}/api.ts`]: '',
    [`${shared}/private.ts`]: '',
    'desktop/app/host/preload.ts': "import '../composition/registry';",
    'desktop/app/web/main.tsx': "import '../composition/registry';",
    'desktop/app/shared/request.ts': "import '../composition/registry';",
    [`${renderer}/index.test.ts`]: source,
    [path]: source,
  }).problems;
  const rejected = `only app entries and tests can import ${composition}`;
  assert.deepEqual(problems, [
    [registry, 2, `feature-api: import ${shared}/api instead of ${shared}/private.ts`],
    ['desktop/app/shared/request.ts', 1, rejected],
    [path, 1, rejected],
  ]);
});

test('features can consume host contracts but not private host modules', t => {
  const {check, policy} = fixture(t, true);
  policy.allow[host] = ['desktop/app/host', 'desktop/app/shared'];
  const file = `${host}/register.ts`;
  assert.deepEqual(check({
    [file]: `import '../../../app/host/api';
import '../../../app/host/private';
import '../../../app/shared/api';`,
    'desktop/app/host/api.ts': '',
    'desktop/app/host/private.ts': '',
    'desktop/app/shared/api.ts': '',
  }).problems, [[file, 2, 'app-host-api: feature cannot import desktop/app/host/private.ts']]);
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
