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
const policy = '.github/ci/linux-native.json';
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
    [policy]: JSON.stringify([native]),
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
    [{[policy]: JSON.stringify([native])}, /missing native check/i],
  ];
  for (const [files, message] of cases) assert.throws(() => discover(fixture(t, files)), message);
});
