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
  const policy: Policy = {...base};
  function check(files: Record<string, string>) {
    return scan(Object.keys(files), path => files[path], {comments: false, policy, root});
  }
  return {check, policy, root};
}

test('feature APIs respect layers and type-only crossings', t => {
  const {check, policy} = fixture(t);
  const files = {
    [path]: "import type {A} from '../../beta/host/api';\nimport '../../beta/host/api';",
    [`${host}/api.ts`]: '',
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

test('driver helpers are restricted to verification and tests, including the native test harness', t => {
  const {root, check} = fixture(t);
  mkdirSync(join(root, 'tooling/driver'), {recursive: true});
  writeFileSync(join(root, 'tooling/driver/helper.mjs'), '');
  const source = "import '../../../../tooling/driver/helper.mjs';";
  const native = 'desktop/features/alpha/native';
  const harness = "import '../../tooling/driver/helper.mjs';";
  const {problems} = check({
    [path]: source,
    [`${renderer}/index.test.ts`]: source,
    [`${native}/image.test.mjs`]: source,
    [`${native}/image.mjs`]: source,
    'desktop/features/alpha/verify/image.runtime.mjs': source,
    'desktop/addon/test.mjs': harness,
    'desktop/addon/install.mjs': harness,
  });
  assert.deepEqual(problems, ['desktop/addon/install.mjs', `${native}/image.mjs`, path]
    .map(file => [file, 1, 'only verification and tests can import tooling/driver']));
});

test('renderers and web consume UI, but only web can reuse the app renderer entry', t => {
  const {check} = fixture(t);
  const web = 'desktop/app/web/WebApp.tsx';
  const app = 'desktop/app/renderer';
  assert.deepEqual(check({
    'desktop/ui/icon.ts': '',
    [`${app}/index.tsx`]: "import '../../ui/icon'; import './widget';",
    [`${app}/widget.tsx`]: '',
    [path]: "import '../../../ui/icon'; import '../../../app/renderer/index';",
    [web]: "import '../../ui/icon'; import '../renderer/index'; import '../renderer/widget';",
  }).problems.map(([file, , message]) => [file, message.split(':')[0]]), [[web, 'app-renderer'], [path, 'app-renderer']]);
});

test('wiring stays private to app composition and still respects layers', t => {
  const {check} = fixture(t);
  const main = 'desktop/app/host/main.ts';
  const view = 'desktop/app/renderer/index.tsx';
  const sharedWiring = `${shared}/wiring.ts`;
  const {problems} = check({
    [sharedWiring]: '',
    [`${host}/wiring.ts`]: '',
    [path]: "import '../../beta/shared/wiring';",
    [main]: "import '../../features/beta/host/wiring';",
    [view]: "import '../../features/beta/host/wiring';",
    'desktop/app/composition/features.ts': "import '../../features/beta/shared/wiring';",
  });
  assert.deepEqual(problems.map(([file, , message]) => [file, message.split(':')[0]]), [
    [view, 'renderer cannot import host'],
    [path, 'feature-api'],
  ]);
});

test('only a layer api.ts is public, including for dynamic and type imports', t => {
  const {check} = fixture(t);
  const {problems} = check({
    [path]: `import type {X} from '../../beta/shared/api';
import './private';
import('../../beta/shared/nested/api');
type X = import('../../beta/shared/model').X;
export {x} from '../../beta/shared/api.ts';`,
    [`${renderer}/private.ts`]: '',
    [`${shared}/api.ts`]: 'export const x = 1; export type X = number;',
    [`${shared}/nested/api.ts`]: '',
    [`${shared}/model.ts`]: '',
  });
  assert.deepEqual(problems.map(([, line, message]) => [line, message.split(':')[0]]), [[3, 'feature-api'], [4, 'feature-api']]);
});

test('feature APIs reject wildcard and default exports but private files may use them', t => {
  const {check} = fixture(t);
  const exports = `export * from './model';
export type * from './model';
export default class Demo {}
export {x as default} from './model';
export {default as demo, type X} from './model';`;
  const api = `${host}/api.ts`;
  const {problems} = check({[api]: exports, [`${host}/private.ts`]: exports, [`${host}/model.ts`]: ''});
  assert.deepEqual(problems, [1, 2, 3, 4].map(line => [api, line, 'api-named-exports: feature APIs require named exports']));
});

test('API cycles traverse private re-exports and type edges but exclude upstream APIs and local cycles', t => {
  const {check} = fixture(t);
  const alpha = `${renderer}/wiring.ts`;
  const beta = 'desktop/features/beta/renderer';
  const gamma = 'desktop/features/gamma/renderer';
  const files = {
    [`${gamma}/index.ts`]: "import '../../alpha/renderer/api';",
    [`${renderer}/api.ts`]: 'export type View = string;',
    [alpha]: "export {view} from './index';",
    [path]: "import './wiring'; import '../../beta/renderer/api';",
    [`${beta}/api.ts`]: "export type {View} from '../../alpha/renderer/api';",
  };
  const {problems} = check(files);
  assert.deepEqual(problems.map(([file, , message]) => [file, message.split(':')[0]]), [[path, 'api-cycle'], [`${beta}/api.ts`, 'api-cycle']]);
  assert.deepEqual(check({...files, [`${beta}/api.ts`]: ''}).problems, []);
});

test('unrelated private files can close a feature cycle across layers, but tests do not', t => {
  const {check} = fixture(t);
  const beta = `${host}/start.ts`;
  const files = {
    [path]: "import type {B} from '../../beta/shared/api';",
    [`${shared}/api.ts`]: 'export type B = string;',
    [beta]: "import '../../gamma/shared/api';",
    'desktop/features/gamma/shared/api.ts': '',
    'desktop/features/alpha/shared/api.ts': '',
  };
  const gamma = 'desktop/features/gamma/renderer/view';
  const back = "import 'react';\nimport '../../alpha/shared/api';";
  assert.deepEqual(check({...files, [`${gamma}.test.ts`]: back}).problems, []);
  assert.deepEqual(check({...files, [`${gamma}.ts`]: back}).problems, [
    [path, 1, 'api-cycle: alpha -> beta within alpha, beta, gamma'],
    [beta, 1, 'api-cycle: beta -> gamma within alpha, beta, gamma'],
    [`${gamma}.ts`, 2, 'api-cycle: gamma -> alpha within alpha, beta, gamma'],
  ]);
});

test('app shared contracts cannot depend on features and only composition entries can consume their APIs', t => {
  const {check} = fixture(t);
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
    ['desktop/app/shared/ipc.ts', 'extension-wall'],
  ]);
});

test('features can consume public APIs and app shared contracts', t => {
  const {check} = fixture(t);
  assert.deepEqual(check({
    [path]: `import '../../beta/shared/api';
import '../../../app/shared/request';`,
    [`${shared}/api.ts`]: '',
    'desktop/app/shared/request.ts': '',
  }).problems, []);
});

test('only app entries and tests can use composition, which consumes public shared APIs', t => {
  const {check} = fixture(t);
  const composition = 'desktop/app/composition';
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
  const {check} = fixture(t);
  const file = `${host}/register.ts`;
  assert.deepEqual(check({
    [file]: `import '../../../app/host/api';
import '../../../app/host/private';
import '../../../app/shared/api';`,
    'desktop/app/host/api.ts': '',
    'desktop/app/host/private.ts': '',
    'desktop/app/shared/api.ts': '',
  }).problems, [[file, 2, `app-host-api: ${host} cannot import desktop/app/host/private.ts`]]);
});

test('same-feature imports respect layers', t => {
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
  assert.deepEqual(problems, [
    [path, 1, `feature-api: import ${host}/api instead of ${host}`],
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

test('shared feature APIs stay standalone leaf contracts without internal re-exports', t => {
  const {check} = fixture(t);
  const api = `${shared}/api.ts`;
  const {problems} = check({
    [api]: "import type {Id} from '../../../app/shared/api';\nexport {x} from './model';",
    [`${shared}/model.ts`]: 'export const x = 1;',
    'desktop/app/shared/api.ts': 'export type Id = string;',
  });
  assert.deepEqual(problems, [[api, 2, `shared-api-leaf: shared/api.ts must be standalone; cannot import ${shared}/model.ts`]]);
});

test('desktop/ui cannot import features even through per-consumer slot files', t => {
  const {check} = fixture(t);
  const {problems} = check({
    'desktop/ui/widget.ts': "import type {X} from '../features/beta/shared/api';",
    'desktop/ui/slots.ts': "import type {X} from '../features/beta/shared/api';",
    'desktop/ui/slots/alpha.ts': "import type {X} from '../../features/beta/shared/api';",
    [`${shared}/api.ts`]: 'export type X = string;',
  });
  assert.deepEqual(problems.map(([file, , message]) => [file, message.split(':')[0]]),
    ['desktop/ui/slots.ts', 'desktop/ui/slots/alpha.ts', 'desktop/ui/widget.ts'].flatMap(file =>
      [[file, 'extension-wall'], [file, 'ui-no-features']]));
});

test('feature imports cannot bypass layer APIs via wiring, directories or repository paths', t => {
  const {check, root} = fixture(t);
  mkdirSync(join(root, 'desktop/features/beta'), {recursive: true});
  const {problems} = check({
    [path]: `export type {X} from '../../beta/shared/wiring';
import 'desktop/features/beta/shared/internal';
import '../../beta';
import type {X} from '../../beta/shared/api';`,
    [`${shared}/api.ts`]: 'export type X = number;',
    [`${shared}/wiring.ts`]: '',
    [`${shared}/internal.ts`]: '',
  });
  assert.deepEqual(problems.map(([, line, message]) => [line, message.split(':')[0]]),
    [[1, 'feature-api'], [2, 'feature-api'], [3, 'feature-api']]);
});

test('leaf contracts reject relative type dependencies in every syntax', t => {
  const {check} = fixture(t);
  const {problems} = check({
    [`${shared}/api.ts`]: `import type {A} from './nested/../model';
export type {B} from '../shared/model';
type C = import('./model').C;`,
    [`${shared}/model.ts`]: '',
  });
  assert.deepEqual(problems.map(([, line, message]) => [line, message.split(':')[0]]),
    [1, 2, 3].map(line => [line, 'shared-api-leaf']));
});

test('renderer contracts cannot expose state, even as types or through a renamed store', t => {
  const {check} = fixture(t);
  const {problems} = check({
    [`${renderer}/api.ts`]: `export {store as publicState} from './store';
export type {State} from './model';
export const mutable = new Map();
export interface ViewProps {title: string}`,
    [`${renderer}/store.ts`]: '',
    [`${renderer}/model.ts`]: '',
  });
  assert.deepEqual(problems.map(([, line, message]) => [line, message.split(':')[0]]),
    [1, 1, 2, 3].map(line => [line, 'renderer-contract']));
});

test('global interfaces and module augmentation cannot aggregate feature APIs', t => {
  const {check} = fixture(t);
  for (const text of [
    'declare global {interface Window {extra: string}} export {};',
    "declare module './api' {interface OmguiApi {extra(): void}}",
    'interface Window {extra: string}',
    'export interface AsyncApi {} export interface AsyncApi {extra(): void}',
    'export interface OmguiApi {optionalFeature(): void}',
  ]) {
    assert.deepEqual(check({[path]: text}).problems.map(([, , message]) => message.split(':')[0]), ['api-augmentation']);
  }
});

test('only composition can collect more than one renderer slot contract', t => {
  const {check} = fixture(t);
  const imports = `import type {BetaSlots as B} from '../../beta/renderer/api';
export type {
  GammaSlots as G
} from '../../gamma/renderer/api';`;
  const {problems} = check({
    [path]: imports,
    'desktop/app/renderer/index.tsx': imports.replaceAll('../../', '../../features/'),
    'desktop/features/beta/renderer/api.ts': 'export interface BetaSlots {}',
    'desktop/features/gamma/renderer/api.ts': 'export interface GammaSlots {}',
  });
  assert.deepEqual(problems, [[path, 2, 'slot-hub: only composition may combine renderer slot contracts']]);
});

test('bundled extensions may be listed at the three roots but never special-cased there or in consumers', t => {
  const {check} = fixture(t);
  for (const [file, layer] of [
    ['desktop/app/renderer/index.tsx', 'renderer'],
    ['desktop/app/host/webActions.ts', 'host'],
    ['desktop/app/composition/extensions.ts', 'shared'],
  ]) {
    const wiring = `desktop/features/jam/${layer}/wiring.ts`;
    const list = `import {jamExtension} from '../../features/jam/${layer}/wiring';\nconst bundledExtensions = [jamExtension];`;
    assert.deepEqual(check({[file]: list, [wiring]: ''}).problems, []);
    const {problems} = check({[file]: `${list}\nuse(jamExtension);\nif (role === 'jam') show();`, [wiring]: ''});
    assert.deepEqual(problems.map(([, line]) => line), [3, 4]);
  }
  for (const file of ['desktop/app/host/main.ts', 'desktop/features/transcript/shared/api.ts', 'desktop/features/tiling/renderer/catalog.test.ts']) {
    const {problems} = check({[file]: "const jamReview = 'jam.board';\nconst path = `features/jam/${id}`;"});
    assert.deepEqual(problems.map(([, line]) => line), [1, 1, 2]);
    assert.ok(problems.every(([, , message]) => message.startsWith('bundled-extension:')));
  }
});

test('neutral code cannot name features in identifiers, literals, templates or paths', t => {
  const {check} = fixture(t);
  for (const file of ['desktop/app/shared/guards.ts', 'desktop/app/composition/bridge.ts', 'desktop/ui/icon.ts']) {
    const {problems} = check({
      [file]: ["const openUserTiles = 'neutral';", "const kind = 'jam';", "const target = '/features/beta/private';",
        'const channel = `voice:${kind}`;', "const allowed = 'pyjama';"].join('\n'),
      [`${shared}/api.ts`]: '',
      'desktop/features/user-tiles/shared/api.ts': '',
      'desktop/features/jam/shared/api.ts': '',
      'desktop/features/voice/shared/api.ts': '',
    });
    assert.deepEqual(problems.map(([, line, message]) => [line, message.split(':')[0]]),
      [1, 2, 3, 4].map(line => [line, 'extension-wall']));
  }
});
