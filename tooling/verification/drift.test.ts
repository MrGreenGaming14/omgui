import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {existsSync, mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import {test} from 'node:test';
import type {TestContext} from 'node:test';
import {discover} from './catalog.ts';
import {drift} from './drift.ts';

const area = 'desktop/features/search';
const scenario = `${area}/verify/find.runtime.mjs`;
const policy = '.github/ci/verification-removals.json';

function repository(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), 'omgui-drift-test-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  function git(...args: string[]) {
    return execFileSync('git', ['-c', 'user.name=Drift Test', '-c', 'user.email=drift@example.test', '-c', 'commit.gpgsign=false', ...args], {
      cwd: root, encoding: 'utf8',
    }).trim();
  }
  git('init', '--quiet', '--initial-branch=work', '--template=');
  return {
    root, git,
    write(files: Record<string, string>) {
      for (const [file, text] of Object.entries(files)) {
        const path = join(root, file);
        mkdirSync(dirname(path), {recursive: true});
        writeFileSync(path, text);
      }
    },
    commit() {
      git('add', '--all');
      git('commit', '--quiet', '-m', 'Fixture');
      return git('rev-parse', 'HEAD');
    },
  };
}

test('deleting lint cases even with a rewritten snapshot requires fresh removal reasons', t => {
  const {root, write, commit} = repository(t);
  const suite = 'tooling/lint/imports.test.ts';
  const api = 'crates/omgui-api-lint/tests/fixtures/reject.rs';
  const snapshot = '.github/ci/lint-fixtures.json';
  const key = ['lint-fixture', suite, 'forbidden'];
  write({
    [suite]: "test('forbidden', reject);", [api]: 'use implementation::Type;',
    [snapshot]: JSON.stringify({[suite]: ['forbidden'], 'omgui-api-lint': [api]}),
    [policy]: JSON.stringify([{key, reason: 'Previous removal'}]),
  });
  const base = commit();
  const audit = () => drift(root, discover(root), base);
  assert.deepEqual(audit().violations, []);
  write({[suite]: `const text = "test('forbidden', reject)";`});
  assert.ok(audit().violations.some(message => message.includes(snapshot)));
  rmSync(join(root, api));
  write({[snapshot]: JSON.stringify({[suite]: []})});
  const removed = audit();
  assert.deepEqual(removed.requiredJustifications.map(change => change.key),
    [key, ['lint-fixture', 'omgui-api-lint', api]]);
  write({[policy]: JSON.stringify(removed.requiredJustifications.map(({key}) => ({key, reason: 'Retired rule'})))});
  assert.deepEqual(audit().violations, []);
});

test('uses the merge base and gates only platform and still-relevant desktop coverage losses', t => {
  const {root, git, write, commit} = repository(t);
  const sentinel = join(root, 'executed');
  write({
    [scenario]: `import '../route.ts';
      import '../deleted.ts';
      import '../original.ts';
      import {writeFileSync} from 'node:fs';
      writeFileSync(${JSON.stringify(sentinel)}, 'must not run');
      export const platforms = ['linux', 'win32'];
      export async function run() {}`,
    [`${area}/input.ts`]: 'export const input = 1;',
    [`${area}/route.ts`]: "import './input.ts';",
    [`${area}/deleted.ts`]: 'export const deleted = 2;',
    [`${area}/original.ts`]: 'export const original = 3;',
  });
  const common = commit();
  git('switch', '--quiet', '-c', 'upstream');
  write({[`${area}/upstream.test.ts`]: ''});
  commit();
  git('switch', '--quiet', 'work');
  rmSync(join(root, `${area}/deleted.ts`));
  renameSync(join(root, `${area}/original.ts`), join(root, `${area}/moved.ts`));
  write({[scenario]: "import '../moved.ts'; export async function run() {}"});

  const diff = drift(root, discover(root), 'upstream');
  assert.equal(diff.mergeBase, common);
  assert.equal(existsSync(sentinel), false);
  assert.deepEqual(diff.removedObligations, [
    {system: 'desktop', id: 'search.find', kind: 'runtime', platform: 'win32', file: scenario},
  ]);
  assert.deepEqual(diff.lostCoverage, [
    {input: `${area}/input.ts`, currentInput: `${area}/input.ts`, system: 'desktop', id: 'search.find', kind: 'runtime'},
    {input: `${area}/route.ts`, currentInput: `${area}/route.ts`, system: 'desktop', id: 'search.find', kind: 'runtime'},
  ]);
  assert.deepEqual(diff.addedEdges, [{kind: 'desktop-import', from: `${area}/moved.ts`, to: scenario}]);
  assert.deepEqual(diff.requiredJustifications.map(change => change.key), [
    ['obligation', 'desktop', 'search.find', 'runtime', 'win32'],
    ['coverage', `${area}/input.ts`, 'desktop', 'search.find', 'runtime'],
    ['coverage', `${area}/route.ts`, 'desktop', 'search.find', 'runtime'],
  ]);
  assert.equal(diff.violations.length, 3);
  const approvals = diff.requiredJustifications.map(({key}) => ({key, reason: 'The behavior is no longer shipped.'}));
  write({[policy]: JSON.stringify(approvals)});
  const justified = drift(root, discover(root), 'upstream');
  assert.deepEqual(justified.violations, []);
  assert.deepEqual(justified.justifiedRemovals, approvals);
});

test('does not flag unchanged CI removal reasons from the base snapshot as unused', t => {
  const {root, write, commit} = repository(t);
  write({
    [scenario]: 'export async function run() {}',
    [policy]: JSON.stringify([{
      key: ['obligation', 'desktop', 'search.find', 'runtime', 'win32'], reason: 'Windows support was retired.',
    }]),
  });
  commit();
  const diff = drift(root, discover(root), 'HEAD');
  assert.deepEqual(diff.violations, []);
});

test('reports lost coverage through a move and does not reuse historical justifications', t => {
  const {root, write, commit} = repository(t);
  write({
    [scenario]: "import '../original.ts'; export async function run() {}",
    [`${area}/original.ts`]: 'export const fixture = 42;',
    [policy]: JSON.stringify([{
      key: ['coverage', `${area}/moved.ts`, 'desktop', 'search.find', 'runtime'], reason: 'An earlier removal.',
    }]),
  });
  const common = commit();
  renameSync(join(root, `${area}/original.ts`), join(root, `${area}/moved.ts`));
  write({[scenario]: 'export async function run() {}'});

  const diff = drift(root, discover(root), common);
  assert.deepEqual(diff.lostCoverage, [
    {input: `${area}/original.ts`, currentInput: `${area}/moved.ts`, system: 'desktop', id: 'search.find', kind: 'runtime'},
  ]);
  assert.match(diff.violations[0], /Lost desktop runtime check search\.find coverage for .*moved\.ts/);
  assert.deepEqual(diff.justifiedRemovals, []);
});

test('Cargo unit targets retain fixture edges when path attributes become nested platform modules', t => {
  const {root, write, commit} = repository(t);
  write({
    'Cargo.toml': '[package]\nname = "sample"\nversion = "0.1.0"\nedition = "2021"\n[lib]\nname = "library"\n',
    'src/lib.rs': '#[cfg(windows)] #[path = "platform/windows.rs"] mod windows;',
    'src/main.rs': '#[cfg(unix)] #[path = "platform/unix.rs"] mod unix;\nfn main() {}',
    'src/platform/windows.rs': '',
    'src/platform/unix.rs': '',
  });
  const common = commit();
  write({
    'src/lib.rs': 'mod platform;',
    'src/main.rs': 'mod platform;\nfn main() {}',
    'src/platform/mod.rs': '#[cfg(windows)] mod windows;\n#[cfg(unix)] mod unix;',
  });
  const diff = drift(root, discover(root), common);
  assert.deepEqual(diff.removedEdges, []);
  assert.deepEqual(diff.addedEdges, [
    {kind: 'rust-fixture', from: 'src/platform/mod.rs', to: 'sample:library'},
    {kind: 'rust-fixture', from: 'src/platform/mod.rs', to: 'sample:sample'},
    {kind: 'rust-fixture', from: 'src/platform/unix.rs', to: 'sample:library'},
    {kind: 'rust-fixture', from: 'src/platform/windows.rs', to: 'sample:sample'},
  ]);
});

test('discovers Cargo unit and integration targets and traces changes to referenced fixture inputs', t => {
  const {root, write, commit} = repository(t);
  const sample = 'crates/sample';
  const pkg = '[package]\nname = "sample"\nversion = "0.1.0"\nedition = "2021"\n';
  const fixture = `${sample}/fixtures`;
  write({
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
    [`${sample}/Cargo.toml`]: `${pkg}[dependencies]\nshared = {path = "../shared"}\n`,
    [`${sample}/src/lib.rs`]: '',
    [`${sample}/src/bin/worker.rs`]: 'fn main() {}',
    [`${sample}/tests/live.rs`]: `const RAW: &[u8] = include_bytes!("../hidden.bin");
      const FIXTURES: &str = "fixtures/";`,
    [`${sample}/hidden.bin`]: 'data',
    [`${fixture}/covered.json`]: '{}',
    [`${fixture}/uncovered.json`]: '[]',
    'crates/shared/Cargo.toml': '[package]\nname = "shared"\nversion = "0.1.0"\nedition = "2021"\n',
    'crates/shared/src/lib.rs': '',
  });
  const common = commit();
  rmSync(join(root, `${sample}/src/bin/worker.rs`));
  write({
    [`${sample}/Cargo.toml`]: pkg,
    [`${sample}/tests/new.rs`]: '',
    [`${sample}/tests/live.rs`]: 'const FIXTURE: &str = "fixtures/covered.json";',
  });

  const diff = drift(root, discover(root), common);
  assert.deepEqual(diff.addedObligations, [
    {system: 'rust', id: 'sample:new', kind: 'integration', platform: null, file: `${sample}/tests/new.rs`},
  ]);
  assert.deepEqual(diff.removedObligations, [
    {system: 'rust', id: 'sample:worker', kind: 'unit-bin', platform: null, file: `${sample}/src/bin/worker.rs`},
  ]);
  assert.deepEqual(diff.addedEdges, [{kind: 'rust-fixture', from: `${fixture}/covered.json`, to: 'sample:live'}]);
  assert.deepEqual(diff.removedEdges, [
    {kind: 'rust-dependency', from: 'shared', to: 'sample', detail: 'normal'},
    {kind: 'rust-fixture', from: `${fixture}/`, to: 'sample:live'},
    {kind: 'rust-fixture', from: `${sample}/hidden.bin`, to: 'sample:live'},
  ]);
  assert.deepEqual(diff.requiredJustifications.map(change => change.key), [
    ['obligation', 'rust', 'sample:worker', 'unit-bin', null],
    ['coverage', `${fixture}/uncovered.json`, 'rust', 'sample:live', 'integration'],
    ['coverage', `${sample}/hidden.bin`, 'rust', 'sample:live', 'integration'],
  ]);
});
