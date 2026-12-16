import assert from 'node:assert/strict';
import {mkdirSync, mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import {test} from 'node:test';
import type {TestContext} from 'node:test';
import {discover, select} from './catalog.ts';
import type {Catalog, SelectOptions} from './catalog.ts';

const alpha = 'desktop/features/alpha';
const beta = 'desktop/features/beta';
const gamma = 'desktop/features/gamma';
const quota = `${alpha}/verify/quota.runtime.mjs`;
const restart = `${alpha}/verify/restart.lifecycle.mjs`;
const details = `${beta}/verify/details.runtime.mjs`;
const native = `${alpha}/native/binding.test.mjs`;
const policy = '.github/ci/native-exclusions.json';
const script = 'export async function run() {}';
const statics = ['repo.lint', 'repo.tooling', 'repo.typecheck'];

function fixture(t: TestContext, files: Record<string, string>) {
  const root = mkdtempSync(join(tmpdir(), 'omgui-catalog-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  for (const [file, text] of Object.entries(files)) {
    const path = join(root, file);
    mkdirSync(dirname(path), {recursive: true});
    writeFileSync(path, text);
  }
  return root;
}

function ids(catalog: Catalog, options: SelectOptions) {
  return select(catalog, options).map(check => check.id);
}

test('discovers desktop checks with stable IDs and filters exact targets and platforms', t => {
  const root = fixture(t, {
    [quota]: `throw new Error('planning must not load a check');\n${script}\nexport const group = 'session';`,
    [restart]: `${script}\nexport const group = 'session';\nexport const platforms = ['linux', 'win32'];`,
    [`${alpha}/renderer/quota.test.ts`]: '',
    [`${alpha}/renderer/config.test.tsx`]: '',
    [`${alpha}/host/config.test.ts`]: '',
    [native]: '',
    [policy]: JSON.stringify({win32: [native]}),
    'desktop/addon/test.mjs': '',
    'desktop/app/host/ipc.test.ts': '',
    'desktop/ui/panel.test.tsx': '',
    'desktop/dist/renderer/generated.test.ts': '',
    'desktop/features/empty/renderer/component.tsx': '',
    'desktop/features/alpha/node_modules/pkg/node_modules.test.ts': '',
  });
  const catalog = discover(root);
  assert.deepEqual(catalog.features, ['addon', 'alpha', 'app', 'empty', 'ui']);
  assert.deepEqual(ids(catalog, {all: true}), [
    'addon.test', 'alpha.binding', 'alpha.config.host', 'alpha.config.renderer', 'alpha.quota', 'alpha.quota.renderer',
    'alpha.restart', 'app.ipc', ...statics, 'ui.panel',
  ]);
  assert.deepEqual(select(catalog, {target: 'alpha.quota'}), [
    {id: 'alpha.quota', feature: 'alpha', tier: 'runtime', file: quota, platforms: ['linux'], group: 'session'},
  ]);
  assert.deepEqual(ids(catalog, {target: 'alpha', platform: 'win32'}), [
    'alpha.config.host', 'alpha.config.renderer', 'alpha.quota.renderer', 'alpha.restart',
  ]);
  assert.deepEqual(ids(catalog, {target: 'alpha', platform: 'darwin'}), [
    'alpha.binding', 'alpha.config.host', 'alpha.config.renderer', 'alpha.quota.renderer',
  ]);
  assert.deepEqual(select(catalog, {target: 'alpha.binding'})[0].platforms, ['linux', 'darwin']);
  assert.deepEqual(select(catalog, {target: 'addon.test'})[0].platforms, ['linux', 'win32', 'darwin']);
  assert.deepEqual(ids(catalog, {failed: ['alpha.restart', 'alpha.removed', 'alpha.binding'], tiers: ['lifecycle']}), ['alpha.restart']);
  assert.deepEqual(ids(catalog, {failed: []}), []);
  assert.deepEqual(ids(catalog, {affected: []}), statics);
  assert.throws(() => select(catalog, {target: 'alpha.missing'}), /unknown verification target/i);
  assert.throws(() => select(catalog, {target: 'empty'}), /no verification checks/i);
  assert.throws(() => select(catalog, {target: 'alpha.quota', platform: 'win32'}), /no verification checks.*win32/i);
});

test('traces changed product files through barrels and consumers without closing over test imports', t => {
  const leaf = `${alpha}/shared/leaf.ts`;
  const retired = `${alpha}/shared/retired.ts`;
  const touchedTest = `${beta}/renderer/model.test.ts`;
  const root = fixture(t, {
    [leaf]: 'export interface Leaf {}',
    [`${alpha}/shared/api.ts`]: "export type {Leaf} from './leaf';",
    [`${alpha}/shared/unused.ts`]: '',
    [`${alpha}/renderer/unrelated.test.ts`]: "import '../shared/unused';",
    [`${beta}/renderer/model.ts`]: "import type {Leaf} from '../../alpha/shared/api.js';\nexport const load = () => import('../../alpha/shared/retired');",
    [touchedTest]: "import './model';",
    [`${gamma}/renderer/other.ts`]: "import '../../alpha/shared/unused';",
    [`${gamma}/renderer/other.test.ts`]: "import './other'; import '../../beta/renderer/isolated';",
    [`${beta}/renderer/isolated.ts`]: '',
    [quota]: script,
    [details]: script,
    [`${gamma}/verify/other.runtime.mjs`]: script,
  });
  const catalog = discover(root);
  assert.deepEqual(catalog.dependencies, {alpha: [], beta: ['alpha'], gamma: ['alpha']});
  const expected = ['alpha.quota', 'beta.details', 'beta.model', ...statics];
  assert.deepEqual(ids(catalog, {affected: [leaf]}), expected);
  assert.deepEqual(ids(catalog, {affected: [retired]}), expected);
  assert.deepEqual(ids(catalog, {affected: [touchedTest]}), ['beta.model', ...statics]);
  assert.deepEqual(ids(catalog, {affected: [leaf, touchedTest], tiers: ['unit']}), ['beta.model']);
});

test('keeps changed check files and referenced fixtures narrow but includes shared execution inputs', t => {
  const customFixture = 'tooling/driver/fixtures/account.mjs';
  const sharedHelper = `${alpha}/verify/account.mjs`;
  const driver = 'tooling/driver/run.mjs';
  const journal = 'crates/journal/fixtures/';
  const sharedUI = 'desktop/ui/panel.tsx';
  const root = fixture(t, {
    [quota]: `import './account.mjs';\n${script}`,
    [restart]: script,
    [details]: `import '../../../../${customFixture}';\n${script}`,
    [sharedHelper]: `import '../../../../${customFixture}';`,
    [customFixture]: 'export const account = {};',
    [driver]: "const desktop = new URL('../../desktop/', import.meta.url);",
    [native]: `const journals = new URL('../../../../${journal}', import.meta.url);\nconst font = new URL('fixtures/Example%20Font.ttf?raw', import.meta.url);`,
    [`${alpha}/native/unrelated.test.mjs`]: '',
    [sharedUI]: '',
    'desktop/ui/panel.test.tsx': "import './panel.js';",
    [`${journal}saved.jsonl`]: '{}',
    [`${alpha}/native/fixtures/Example Font.ttf`]: '',
    'tooling/cli/index.ts': '',
  });
  const catalog = discover(root);
  assert.deepEqual(ids(catalog, {affected: [quota]}), ['alpha.quota', ...statics]);
  assert.deepEqual(ids(catalog, {affected: [customFixture]}), ['alpha.quota', 'beta.details', ...statics]);
  assert.deepEqual(ids(catalog, {affected: [sharedHelper]}), ['alpha.quota', ...statics]);
  assert.deepEqual(ids(catalog, {affected: [`${journal}deleted.jsonl`]}), ['alpha.binding', ...statics]);
  assert.deepEqual(ids(catalog, {affected: [`${alpha}/native/fixtures/Example Font.ttf`]}), ['alpha.binding', ...statics]);
  assert.deepEqual(ids(catalog, {affected: [driver]}), ['alpha.quota', 'alpha.restart', 'beta.details', ...statics]);
  assert.deepEqual(ids(catalog, {affected: ['tooling/cli/index.ts']}), statics);
  assert.deepEqual(ids(catalog, {affected: [sharedUI]}), ['alpha.quota', 'alpha.restart', 'beta.details', ...statics, 'ui.panel']);
  const full = ['alpha.binding', 'alpha.quota', 'alpha.restart', 'alpha.unrelated', 'beta.details', ...statics, 'ui.panel'];
  assert.deepEqual(ids(catalog, {affected: ['crates/unowned/src/lib.rs']}), full);
  assert.deepEqual(ids(catalog, {affected: ['desktop/package.json']}), full);
});

test('discovers literal file reads, deleted fixture descendants and declared subprocess inputs', t => {
  const helper = `${alpha}/native/fixture.mjs`;
  const local = `${alpha}/native/fixtures/input.json`;
  const external = 'test-data/saved/';
  const declared = 'test-data/subprocess.toml';
  const unit = `${beta}/renderer/model.test.ts`;
  const unrelated = `${alpha}/native/unrelated.test.mjs`;
  const root = fixture(t, {
    [native]: `import './fixture.mjs';
      import {createRequire as loader} from 'node:module';
      loader(import.meta.url)('./worker.cjs');`,
    [helper]: `import path from 'node:path';
      import * as fs from 'node:fs';
      const input = path.join(import.meta.dirname, 'fixtures', 'input.json');
      fs.promises.readFile(input);
      path.join(import.meta.dirname, 'fixtures', 'unused.json');`,
    [`${alpha}/native/worker.cjs`]: `const {readdirSync: entries} = require('node:fs');
      entries('../${external.slice(0, -1)}');`,
    [quota]: `${script}\nexport const verificationInputs = ['${declared}'];`,
    [unit]: `import {readFileSync as read} from 'node:fs'; read('../${declared}');`,
    [unrelated]: '',
    [local]: '{}',
    [declared]: '',
  });
  const catalog = discover(root);
  assert.deepEqual(ids(catalog, {affected: [local]}), ['alpha.binding', ...statics]);
  assert.deepEqual(ids(catalog, {affected: [`${external}removed.json`]}), ['alpha.binding', ...statics]);
  assert.deepEqual(ids(catalog, {affected: [declared]}), ['alpha.quota', 'beta.model', ...statics]);
  assert.deepEqual(ids(catalog, {affected: [`${alpha}/native/fixtures/unused.json`], tiers: ['native']}), ['alpha.binding', 'alpha.unrelated']);
});

test('validates explicit inputs before they can broaden selection', t => {
  for (const inputs of ["['../outside']", "['fixtures//input']", "['fixtures/*']", "['same', 'same']", 'load()']) {
    const root = fixture(t, {[quota]: `${script}\nexport const verificationInputs = ${inputs};`});
    assert.throws(() => ids(discover(root), {affected: ['fixtures/input']}), /verificationInputs must be a literal array/);
  }
  const root = fixture(t, {[quota]: `${script}\nexport const verificationInputs = ['fixtures'];`, 'fixtures/input': ''});
  assert.throws(() => ids(discover(root), {affected: ['fixtures/input']}), /must end in \/ only for directories/);
});

test('a packaging script change selects its Node unit tests without loading the native addon', t => {
  const root = fixture(t, {
    'desktop/build/manifest.mjs': 'export const name = "app";',
    'desktop/build/manifest.test.mjs': "import './manifest.mjs';",
    [native]: '',
  });
  const catalog = discover(root);
  assert.deepEqual(ids(catalog, {affected: ['desktop/build/manifest.mjs'], tiers: ['unit', 'native']}), ['build.manifest']);
});

test('reports unclassified standalone tests without treating fixtures or test factories as checks', t => {
  for (const [file, text] of [
    ['desktop/app/regr.spec.ts', ''],
    ['desktop/build/check.test.js', ''],
    [`${alpha}/native/nested/regression.test.mjs`, ''],
    [`${alpha}/shared/regression.ts`, "import {test as runCase} from 'node:test'; runCase('case', () => {});"],
    ['desktop/build/probe.cjs', "const {test} = require('node:test'); test('probe', () => {});"],
  ]) {
    assert.throws(() => discover(fixture(t, {[file]: text})), /unclassified desktop test/);
  }
  const root = fixture(t, {
    [`${alpha}/verify/fixtures/sample.test.mjs`]: "import test from 'node:test'; test('sample', () => {});",
    [`${alpha}/shared/__tests__/helper.ts`]: "import {test} from 'node:test'; export function factory() { test('factory', () => {}); }",
    [`${alpha}/shared/__tests__/model.test.ts`]: '',
  });
  assert.deepEqual(ids(discover(root), {tiers: ['unit']}), ['alpha.model']);
});

test('rejects malformed or missing scenario promises during discovery', t => {
  const cases: [Record<string, string>, RegExp][] = [
    [{[quota]: 'export default async function run() {}'}, /missing.*run/],
    [{[quota]: 'export function run() {}'}, /run must be an async function/],
    [{[quota]: `${script}\nexport const platforms = ['linux', 'linux'];`}, /platforms.*unique/],
    [{[quota]: `${script}\nexport const platforms = process.platform === 'linux' ? ['linux'] : ['win32'];`}, /platforms.*literal array/],
    [{[quota]: `${script}\nexport let group = 'account';`}, /group.*exported const/],
    [{[quota]: `${script}\nexport function group() { return 'account'; }`}, /invalid group export/],
    [{[`${alpha}/verify/bad id.runtime.mjs`]: script}, /expected <behavior>/],
    [{[quota]: script, [`${alpha}/verify/quota.lifecycle.mjs`]: script}, /duplicate check id alpha.quota/i],
    [{[policy]: JSON.stringify({win32: [native]})}, /missing native check/i],
    [{[native]: '', [policy]: JSON.stringify([native])}, /keyed by platform/],
    [{[native]: '', [policy]: JSON.stringify({freebsd: [native]})}, /unknown platform "freebsd"/],
    [{[native]: '', [policy]: JSON.stringify({darwin: [native, native]})}, /invalid darwin native test path/],
    [{[native]: '', [policy]: JSON.stringify({darwin: [quota]})}, /invalid darwin native test path/],
    [{[native]: '', [policy]: JSON.stringify({linux: [native], win32: [native], darwin: [native]})}, /excluded on every platform/],
  ];
  for (const [files, message] of cases) assert.throws(() => discover(fixture(t, files)), message);
});
