import assert from 'node:assert/strict';
import { globSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { parse } from 'yaml';

export const verificationInputs = ['.github/workflows/', '.github/actions/', '.github/ci/lean.sh', 'tooling/toolchains.json', 'netd/go.mod'];

const root = fileURLToPath(new URL('../..', import.meta.url));
const sha = /^[\w.-]+\/[\w.-]+(?:\/[\w./-]+)?@[0-9a-f]{40}$/;
const pin = name => '${{ steps.pins.outputs.' + name + ' }}';
const gate = "github.repository == 'Security-Society-at-LSU/omgui' && github.ref == 'refs/heads/main'";
const publication = { contents: 'write', 'id-token': 'write', attestations: 'write' };
const release = '.github/workflows/release.yml';
const nightly = '.github/workflows/nightly.yml';
const checks = '.github/workflows/nightly-checks.yml';
const rust = '.github/actions/rust/action.yml';
const runtime = './.github/actions/runtime';

function checkUses(uses, documents, reusable = false) {
  if (uses.startsWith('./')) {
    const path = uses.slice(2);
    const candidates = reusable && path.startsWith('.github/workflows/') ? [path] :
      !reusable && path.startsWith('.github/actions/') ? [`${path}/action.yml`, `${path}/action.yaml`] : [];
    assert.ok(candidates.some(candidate => documents.has(candidate)), `Unknown local action or workflow: ${uses}`);
  } else {
    assert.match(uses, sha, `External Actions require a full commit SHA: ${uses}`);
  }
}

function readOnly(permissions) {
  assert.ok(permissions && typeof permissions === 'object' && !Array.isArray(permissions), 'Expected an explicit read-only permission map');
  for (const level of Object.values(permissions)) assert.ok(level === 'read' || level === 'none', `Unexpected permission: ${level}`);
}

function checkWorkflow(path, workflow) {
  const triggers = workflow.on;
  const events = typeof triggers === 'string' ? [triggers] : Array.isArray(triggers) ? triggers : Object.keys(triggers);
  assert.ok(!events.includes('pull_request_target'), `${path} must not use pull_request_target`);
  if (path === nightly) assert.deepEqual(events, ['workflow_call']);
  if (path === checks) {
    assert.deepEqual(events.sort(), ['schedule', 'workflow_dispatch']);
    assert.equal(workflow.jobs.windows.uses, './.github/workflows/ci.yml');
    assert.equal(workflow.jobs.mutation.if, "github.repository == 'Security-Society-at-LSU/omgui' && github.ref == 'refs/heads/main'");
    assert.deepEqual(workflow.jobs.mutation.permissions, { contents: 'read', issues: 'write' });
  }
  if (path === release) {
    assert.deepEqual(events.sort(), ['push', 'workflow_dispatch']);
    assert.deepEqual(triggers.push, { branches: ['main'] });
  }
  readOnly(workflow.permissions);
  for (const [name, job] of Object.entries(workflow.jobs)) {
    if (name === 'publish' && (path === release || path === nightly)) {
      assert.deepEqual(job.permissions, publication);
      assert.ok(!events.includes('pull_request'), `${path} must not publish from PRs`);
      if (path === release) {
        assert.equal(job.uses, `./${nightly}`);
        assert.equal(job.if, `${gate} && needs.setup.outputs.channel != ''`);
      } else {
        assert.equal(job.if, gate);
      }
    } else if (job.permissions !== undefined && !(path === checks && name === 'mutation')) {
      readOnly(job.permissions);
    }
  }
}

function checkPins(path, text) {
  assert.doesNotMatch(text, /(?<![\d.])\d+\.\d+\.\d+(?![\d.])|\b(?:strace|xauth|xvfb)=\d/, `${path}: put tool versions in tooling/toolchains.json`);
}

function checkToolPins(path, tools) {
  const expected = new Set(['audit', 'machete', 'mutants', 'nextest'].map(name => `cargo-${name}@${pin(name)}`));
  for (const tool of tools.split(',')) {
    assert.ok(expected.has(tool.trim()), `${path}: use the matching toolchains output for ${tool}`);
  }
}

function checkPinOrder(path, steps) {
  let ready = false;
  for (const step of steps) {
    if (JSON.stringify(step).includes('steps.pins.outputs.')) {
      assert.ok(ready, `${path}: run the toolchains action before consuming pins`);
    }
    if (step.id === 'pins') {
      assert.equal(step.uses, './.github/actions/toolchains');
      assert.equal(step.if, undefined);
      assert.equal(step['continue-on-error'] ?? false, false);
      ready = true;
    }
  }
}

function checkSetup(path, action, step) {
  assert.ok(!['actions/setup-node', 'actions/setup-go'].includes(action), `${path}: install Node and Go through ${runtime}`);
  if (action === runtime) {
    assert.ok(['go', path === release ? 'nodeRelease' : 'nodeCI'].includes(step.with?.tool), `${path}: select the correct runtime pin`);
  }
  if ([runtime, './.github/actions/rust', './.github/actions/rust/cache', 'taiki-e/install-action', 'golangci/golangci-lint-action'].includes(action)) {
    const minutes = step['timeout-minutes'];
    assert.ok(Number.isInteger(minutes) && minutes > 0, `${path}: ${action} needs timeout-minutes`);
  }
}

function checkDocuments(documents, goMod) {
  const main = "(github.event_name == 'push' || github.event_name == 'schedule') && github.ref == 'refs/heads/main'";
  for (const [path, doc] of documents) {
    const steps = [];
    if (path.startsWith('.github/workflows/')) {
      checkWorkflow(path, doc);
      for (const job of Object.values(doc.jobs)) {
        checkPinOrder(path, job.steps ?? []);
        steps.push(job, ...(job.steps ?? []));
      }
    } else {
      checkPinOrder(path, doc.runs.steps ?? []);
      steps.push(...(doc.runs.steps ?? []));
    }
    for (const step of steps) {
      if (!step.uses) continue;
      const reusable = Object.values(doc.jobs ?? {}).includes(step);
      checkUses(step.uses, documents, reusable);
      const action = step.uses.toLowerCase().split('@', 1)[0];
      if (action === 'actions/cache/save') {
        const prAddon = path === '.github/workflows/ci.yml' && step.with.path === 'desktop/native'
          && step.if?.startsWith("github.event_name == 'pull_request' && ");
        assert.ok(prAddon || step.if?.includes(main), `${path} cache save must be guarded by main push or schedule`);
      }
      if (action === './.github/actions/rust/cache' && /^\.github\/workflows\/ci(?:-rust-backend)?\.yml$/.test(path)) {
        assert.equal(step.with.trusted, '${{ ' + main + ' }}');
        if (step.with['save-cache'] !== 'false') assert.equal(step.with['save-cache'], step.with.trusted);
      }
      if (action === 'actions/checkout') assert.equal(step.with?.['persist-credentials'], false, `${path} checkout must not persist credentials`);
      checkSetup(path, action, step);
      if (action === 'dtolnay/rust-toolchain') assert.equal(step.with?.toolchain, pin('rust'));
      if (action === 'golangci/golangci-lint-action') assert.equal(step.with?.version, `v${pin('golangciLint')}`);
      if (action === 'taiki-e/install-action') checkToolPins(path, step.with?.tool);
    }
  }
  const sccache = documents.get('.github/actions/sccache/action.yml').runs.steps;
  assert.equal(sccache.find(step => step.env?.VERSION)?.env.VERSION, pin('sccache'));
  const ci = documents.get('.github/workflows/ci.yml');
  assert.deepEqual(ci.on.merge_group, { types: ['checks_requested'] });
  assert.ok(ci.on.pull_request.types.includes('edited'));
  for (const event of ['labeled', 'unlabeled']) assert.ok(ci.on.pull_request.types.includes(event));
  const policy = ci.jobs.setup.steps.find(step => step.run === 'python3 tooling/lint/policy.py');
  assert.ok(policy && !policy.if && !policy['continue-on-error']);
  const verify = "github.event.action != 'edited' || github.event.changes.base != null";
  const metadata = "github.event.action == 'edited' && !github.event.changes.base";
  assert.equal(ci.jobs.setup.if, verify);
  assert.equal(ci.jobs.coverage.if, `always() && (${verify})`);
  assert.ok(ci.jobs.coverage.needs.includes('formal') && ci.jobs.history.needs.includes('formal'));
  assert.equal(ci.jobs.formal.if, "needs.setup.outputs.formal == 'true'");
  assert.equal(ci.jobs.macos.if, "needs.setup.outputs.macos != 'null'");
  assert.ok(ci.jobs.coverage.needs.includes('macos'));
  assert.ok(ci.jobs.history.needs.includes('macos'));
  assert.ok(!ci.jobs.mutation && !ci.jobs.coverage.needs.includes('mutation') && !ci.jobs.history.needs.includes('mutation'));
  const rustBackend = documents.get('.github/workflows/ci-rust-backend.yml');
  assert.equal(documents.get(release).jobs.checks.uses, './.github/workflows/ci.yml');
  for (const job of [ci.jobs.desktop, ci.jobs.macos]) {
    assert.equal(job.permissions.actions, 'read');
    assert.ok(job.steps.some(step => step.uses === './.github/actions/restore-addon'));
  }
  const clippy = rustBackend.jobs.clippy.steps.find(step => step.with?.name?.startsWith('coverage-clippy-'));
  assert.equal(clippy.if, 'always()');
  assert.equal(clippy.with.path.trim(), "${{ runner.temp }}/results.jsonl\n${{ job.status == 'success' && format('{0}/passed.jsonl', runner.temp) || '' }}");
  assert.equal(rustBackend.jobs.clippy.needs, undefined);
  assert.equal(rustBackend.jobs.test.needs, 'compile');
  assert.ok(!rustBackend.jobs.compile.steps.some(step => String(step.run ?? '').includes('ci-rust.py clippy')));
  assert.ok(rustBackend.jobs.clippy.steps.some(step => String(step.run ?? '').includes('ci-rust.py clippy')));
  assert.equal(ci.jobs.required.needs, 'coverage');
  assert.equal(ci.jobs.required.if, `always() && (${verify})`);
  assert.equal(ci.jobs.required.name, "${{ " + metadata + " && 'Metadata only' || 'setup' }}");
  assert.equal(ci.concurrency['cancel-in-progress'], "${{ github.event_name == 'pull_request' && (" + verify + ') }}');
  assert.ok(ci.concurrency.group.endsWith("${{ " + metadata + " && '-metadata' || '' }}"));
  assert.ok(ci['run-name'].startsWith("${{ " + metadata + " && format('Metadata only #{0}', github.event.pull_request.number) || "));
  const { env, steps } = documents.get(release).jobs.package;
  const setup = (list, action) => list.find(step => step.uses?.startsWith(`${action}@`))?.with ?? {};
  assert.equal(env.GOTOOLCHAIN, 'local');
  const runtimes = steps.filter(step => step.uses === runtime).map(step => step.with.tool);
  assert.ok(runtimes.includes('go') && runtimes.includes('nodeRelease'));
  assert.match(goMod, /^go \d+\.\d+\.\d+$/m);
  const toolchain = /^toolchain\s+(\S+)$/m.exec(goMod);
  if (toolchain) assert.match(toolchain[1], /^go\d+\.\d+\.\d+$/);
  assert.equal(setup(documents.get(rust).runs.steps, 'dtolnay/rust-toolchain').toolchain, pin('rust'));
}

test('repository workflows and composite actions enforce release security policy', () => {
  const files = globSync(['.github/workflows/*.{yml,yaml}', '.github/actions/**/action.{yml,yaml}'], { cwd: root });
  const documents = new Map(files.map(file => {
    const text = readFileSync(resolve(root, file), 'utf8');
    checkPins(file, text);
    return [file.replaceAll('\\', '/'), parse(text)];
  }));
  const lean = readFileSync(resolve(root, '.github/ci/lean.sh'), 'utf8');
  checkPins('.github/ci/lean.sh', lean);
  assert.match(lean, /^\s*curl .*--proto ['"]?=https['"]? /m);
  const { goMod } = JSON.parse(readFileSync(resolve(root, 'tooling/toolchains.json'), 'utf8'));
  checkDocuments(documents, readFileSync(resolve(root, goMod), 'utf8'));
});

test('composite actions cannot save shared caches without a trusted main event', () => {
  const save = { uses: `actions/cache/save@${'a'.repeat(40)}`, if: "steps.binary.outputs.cache-hit != 'true'" };
  const documents = new Map([['.github/actions/example/action.yml', { runs: { steps: [save] } }]]);
  assert.throws(() => checkDocuments(documents), /cache save must be guarded/);
});

test('pin consumers require a preceding unconditional toolchains step in the same job', () => {
  const setup = { id: 'pins', uses: './.github/actions/toolchains' };
  const consumer = { with: { 'node-version': pin('nodeCI') } };
  for (const steps of [[consumer], [consumer, setup], [{ ...setup, id: 'other' }, consumer]]) {
    assert.throws(() => checkPinOrder('job', steps), /before consuming pins/);
  }
  for (const override of [{ uses: './.github/actions/rust' }, { if: 'false' }, { 'continue-on-error': true }]) {
    assert.throws(() => checkPinOrder('job', [{ ...setup, ...override }, consumer]), assert.AssertionError);
  }
});

test('runtime setup cannot bypass the shared installer, release pin or timeout', () => {
  for (const action of ['actions/setup-go', 'actions/setup-node']) {
    assert.throws(() => checkSetup(release, action, { 'timeout-minutes': 10 }), /through/);
  }
  for (const tool of ['go', 'nodeRelease']) {
    assert.throws(() => checkSetup(release, runtime, { with: { tool } }), /timeout-minutes/);
  }
  assert.throws(() => checkSetup(release, runtime, { with: { tool: 'nodeCI' }, 'timeout-minutes': 10 }), /runtime pin/);
});

test('every installed tool requires its own pin, including later entries in lists', () => {
  const mutants = `cargo-mutants@${pin('mutants')}`;
  const nextest = `cargo-nextest@${pin('nextest')}`;
  for (const tools of ['cargo-mutants@latest', `cargo-mutants,${nextest}`, `${mutants},cargo-nextest@${pin('mutants')}`, `${nextest},cargo-mutants@main`]) {
    assert.throws(() => checkToolPins('workflow', tools), /matching toolchains output/);
  }
});

test('rejects inline versions in action inputs, shell downloads and cache keys', () => {
  for (const line of ['tool: cargo-nextest@1.2.3', 'curl https://example.org/v1.2.3/tool', 'key: lean-linux-1.2.3-abc',
    'run: apt-get download strace=1.2-3', 'run: go install go1.2.3']) {
    assert.throws(() => checkPins('workflow', line), /toolchains.json/);
  }
});

test('rejects floating and unrecognized local Actions', () => {
  const documents = new Map([[rust, {}]]);
  checkUses('./.github/actions/rust', documents);
  assert.throws(() => checkUses('owner/repo/subdir@v2', documents), /full commit SHA/);
  assert.throws(() => checkUses('./.github/actions/missing', documents), /Unknown local/);
});

test('rejects write grants on PRs and changed publication gates', () => {
  assert.throws(() => checkWorkflow('.github/workflows/ci.yml', {
    on: 'pull_request', permissions: {}, jobs: { build: { permissions: { contents: 'write' } } },
  }), /Unexpected permission/);
  assert.throws(() => checkWorkflow(nightly, {
    on: 'workflow_call', permissions: {}, jobs: { publish: { permissions: publication, if: `${gate} || true` } },
  }), /strictly equal/);
});
