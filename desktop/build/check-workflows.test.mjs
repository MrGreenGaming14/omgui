import assert from 'node:assert/strict';
import { globSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { parse } from 'yaml';

export const verificationInputs = ['.github/workflows/', '.github/actions/', 'netd/go.mod'];

const root = fileURLToPath(new URL('../..', import.meta.url));
const sha = /^[\w.-]+\/[\w.-]+(?:\/[\w./-]+)?@[0-9a-f]{40}$/;
const exact = /^\d+\.\d+\.\d+$/;
const gate = "github.repository == 'MrGreenGaming14/omgui' && github.ref == 'refs/heads/main'";
const publication = { contents: 'write', 'id-token': 'write', attestations: 'write' };
const release = '.github/workflows/release.yml';
const nightly = '.github/workflows/nightly.yml';
const stacked = '.github/workflows/stacked.yml';
const queue = '.github/workflows/queue.yml';
const stackGate = "(github.event_name == 'push' && !github.event.deleted) || " +
  '(github.event.pull_request.head.repo.full_name == github.repository && ' +
  "(github.event.pull_request.merged || (github.event.action == 'synchronize' && contains(github.event.pull_request.labels.*.name, 'conflict')))) || " +
  "(github.event.workflow_run.event == 'pull_request' && github.event.workflow_run.conclusion == 'success' && " +
  'github.event.workflow_run.head_repository.full_name == github.repository)';
const stackEvents = {
  push: { 'branches-ignore': ['main'] }, pull_request: { types: ['closed', 'synchronize'] },
  workflow_run: { workflows: ['ci'], types: ['completed'] },
};
const rust = '.github/actions/rust/action.yml';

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
  if (path === stacked || path === queue) {
    const job = path === stacked ? workflow.jobs.retarget : workflow.jobs.advance;
    if (path === stacked) {
      assert.deepEqual(triggers, stackEvents);
      assert.equal(job.if, stackGate);
      assert.match(job.concurrency.group, /github\.ref/);
      assert.equal(job.concurrency['cancel-in-progress'], false);
    } else {
      assert.deepEqual(triggers, {
        push: { branches: ['main'] },
        pull_request: { branches: ['main'], types: ['ready_for_review'] },
        workflow_run: { workflows: ['ci'], types: ['completed'] },
      });
      assert.equal(job.concurrency['cancel-in-progress'], false);
      assert.doesNotMatch(job.concurrency.group, /\$\{\{/);
    }
    assert.deepEqual(job.permissions, { contents: 'read' });
    assert.equal(job.steps[1].env.QUEUE_TOKEN, '${{ secrets.QUEUE_TOKEN }}');
    assert.equal(job.steps[0].uses.split('@')[0], 'actions/checkout');
    assert.equal(job.steps[0].with.ref, '${{ github.event.repository.default_branch }}');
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
    } else if (job.permissions !== undefined) {
      readOnly(job.permissions);
    }
  }
}

function checkDocuments(documents, goMod) {
  for (const [path, doc] of documents) {
    const steps = [];
    if (path.startsWith('.github/workflows/')) {
      checkWorkflow(path, doc);
      for (const job of Object.values(doc.jobs)) steps.push(job, ...(job.steps ?? []));
    } else {
      steps.push(...(doc.runs.steps ?? []));
    }
    for (const step of steps) {
      if (!step.uses) continue;
      const reusable = Object.values(doc.jobs ?? {}).includes(step);
      checkUses(step.uses, documents, reusable);
      const action = step.uses.toLowerCase().split('@', 1)[0];
      if (action === 'actions/checkout') assert.equal(step.with?.['persist-credentials'], false, `${path} checkout must not persist credentials`);
      if (action === 'actions/setup-node') assert.match(step.with?.['node-version'], exact);
      if (action === 'actions/setup-go') assert.equal(step.with?.['go-version-file'], 'netd/go.mod');
      if (action === 'golangci/golangci-lint-action') assert.match(step.with?.version, /^v\d+\.\d+\.\d+$/);
    }
  }
  assert.ok(documents.has(stacked) && documents.has(queue));
  const ci = documents.get('.github/workflows/ci.yml');
  assert.deepEqual(ci.on.merge_group, { types: ['checks_requested'] });
  assert.equal(ci.jobs.coverage.if, 'always()');
  assert.equal(ci.jobs.required.name, 'setup');
  assert.equal(ci.jobs.required.needs, 'coverage');
  assert.equal(ci.jobs.required.if, 'always()');
  const { env, steps } = documents.get(release).jobs.package;
  const setup = (list, action) => list.find(step => step.uses?.startsWith(`${action}@`))?.with ?? {};
  assert.equal(env.GOTOOLCHAIN, 'local');
  assert.equal(setup(steps, 'actions/setup-go')['go-version-file'], 'netd/go.mod');
  assert.match(goMod, /^go \d+\.\d+\.\d+$/m);
  const toolchain = /^toolchain\s+(\S+)$/m.exec(goMod);
  if (toolchain) assert.match(toolchain[1], /^go\d+\.\d+\.\d+$/);
  assert.match(setup(steps, 'actions/setup-node')['node-version'], exact);
  assert.match(setup(documents.get(rust).runs.steps, 'dtolnay/rust-toolchain').toolchain, exact);
}

test('repository workflows and composite actions enforce release security policy', () => {
  const files = globSync(['.github/workflows/*.{yml,yaml}', '.github/actions/**/action.{yml,yaml}'], { cwd: root });
  const documents = new Map(files.map(file => [file.replaceAll('\\', '/'), parse(readFileSync(resolve(root, file), 'utf8'))]));
  checkDocuments(documents, readFileSync(resolve(root, 'netd/go.mod'), 'utf8'));
});

test('rejects floating and unrecognized local Actions', () => {
  const documents = new Map([[rust, {}]]);
  checkUses('./.github/actions/rust', documents);
  assert.throws(() => checkUses('owner/repo/subdir@v2', documents), /full commit SHA/);
  assert.throws(() => checkUses('./.github/actions/missing', documents), /Unknown local/);
});

test('rejects write grants on PRs and changed publication gates', () => {
  assert.throws(() => checkWorkflow(stacked, {
    on: stackEvents,
    permissions: {}, jobs: { retarget: { if: `${stackGate} || true` } },
  }), /strictly equal/);
  assert.throws(() => checkWorkflow('.github/workflows/ci.yml', {
    on: 'pull_request', permissions: {}, jobs: { build: { permissions: { contents: 'write' } } },
  }), /Unexpected permission/);
  assert.throws(() => checkWorkflow(nightly, {
    on: 'workflow_call', permissions: {}, jobs: { publish: { permissions: publication, if: `${gate} || true` } },
  }), /strictly equal/);
});
