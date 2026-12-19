import assert from 'node:assert/strict';
import {fileURLToPath} from 'node:url';
import {test} from 'node:test';
import {parse} from 'yaml';
import {checkDependabot, checkRepository, checkWorkflow} from './workflows.ts';

const checkout = 'actions/checkout@11d5960a326750d5838078e36cf38b85af677262';
const documents = new Map<string, unknown>();

function validWorkflow() {
  return parse(`
name: test
on: pull_request
permissions:
  contents: read
jobs:
  check:
    permissions:
      contents: read
    runs-on: ubuntu-24.04
    steps:
      - uses: ${checkout}
        with:
          persist-credentials: false
      - run: echo ok
`);
}

function validDependabot() {
  const update = (ecosystem: string, directory: string) => ({
    'package-ecosystem': ecosystem,
    directory,
    schedule: {interval: 'weekly'},
    'open-pull-requests-limit': 5,
    groups: {[`${ecosystem}-minor-patch`]: {patterns: ['*'], 'update-types': ['minor', 'patch']}},
  });
  return {
    version: 2,
    updates: [
      update('cargo', '/'),
      update('gomod', '/netd'),
      update('npm', '/desktop'),
      update('github-actions', '/'),
    ],
  };
}

test('accepts least-privilege pinned workflows', () => {
  assert.deepEqual(checkWorkflow('.github/workflows/test.yml', validWorkflow(), documents), []);
});

test('rejects unpinned actions, pull_request_target, write permissions and credential persistence', () => {
  const unpinned = parse(`
on: pull_request
permissions:
  contents: read
jobs:
  check:
    steps:
      - uses: actions/checkout@v4
`);
  assert.ok(checkWorkflow('.github/workflows/test.yml', unpinned, documents).some(item => item.id === 'workflow:unpinned-action'));
  const target = parse(`
on: pull_request_target
permissions:
  contents: read
jobs:
  check:
    steps: []
`);
  assert.ok(checkWorkflow('.github/workflows/test.yml', target, documents).some(item => item.id === 'workflow:pull-request-target'));
  const write = parse(`
on: pull_request
permissions:
  contents: write
jobs:
  check:
    permissions:
      contents: write
    steps: []
`);
  assert.equal(checkWorkflow('.github/workflows/test.yml', write, documents).filter(item => item.id === 'workflow:write-permission').length, 2);
  const persist = parse(`
on: pull_request
permissions:
  contents: read
jobs:
  check:
    steps:
      - uses: ${checkout}
`);
  assert.ok(checkWorkflow('.github/workflows/test.yml', persist, documents).some(item => item.id === 'workflow:persist-credentials'));
});

test('rejects inherited secrets, secrets in run scripts and unpinned containers', () => {
  const inherited = parse(`
on: pull_request
permissions:
  contents: read
jobs:
  call:
    uses: ./.github/workflows/other.yml
    secrets: inherit
`);
  assert.ok(checkWorkflow('.github/workflows/test.yml', inherited, new Map<string, unknown>([['.github/workflows/other.yml', {}]])).some(item => item.id === 'workflow:secrets-inherit'));
  const inline = parse(`
on: pull_request
permissions:
  contents: read
jobs:
  check:
    steps:
      - run: echo \${{ secrets.TOKEN }}
`);
  assert.ok(checkWorkflow('.github/workflows/test.yml', inline, documents).some(item => item.id === 'workflow:secret-in-run'));
  const container = parse(`
on: pull_request
permissions:
  contents: read
jobs:
  check:
    container: node:22
    steps: []
`);
  assert.ok(checkWorkflow('.github/workflows/test.yml', container, documents).some(item => item.id === 'workflow:unpinned-container'));
  const digest = parse(`
on: pull_request
permissions:
  contents: read
jobs:
  check:
    container: node@sha256:abc
    steps: []
`);
  assert.deepEqual(checkWorkflow('.github/workflows/test.yml', digest, documents), []);
});

test('limits nightly mutation issue reporting to the canonical main branch and nightly triggers', () => {
  const path = '.github/workflows/nightly-checks.yml';
  const gate = "github.repository == 'Security-Society-at-LSU/omgui' && github.ref == 'refs/heads/main'";
  const job = {if: gate, permissions: {contents: 'read', issues: 'write'}};
  const workflow = {on: ['schedule', 'workflow_dispatch'], permissions: {contents: 'read'}, jobs: {mutation: job}};
  const documents = new Map();
  assert.deepEqual(checkWorkflow(path, workflow, documents), []);
  for (const modified of [
    {...workflow, on: [...workflow.on, 'pull_request']},
    {...workflow, jobs: {mutation: {...job, if: `${gate} || true`}}},
    {...workflow, jobs: {mutation: {...job, permissions: {...job.permissions, contents: 'write'}}}},
    {...workflow, jobs: {other: job}},
  ]) {
    assert.ok(checkWorkflow(path, modified, documents).some(item => item.id === 'workflow:write-permission'));
  }
  assert.ok(checkWorkflow('.github/workflows/other.yml', workflow, documents).some(item => item.id === 'workflow:write-permission'));
});

test('allows only exact protected publication grants', () => {
  const release = parse(`
on:
  push:
    branches: [main]
permissions:
  contents: read
jobs:
  publish:
    if: github.repository == 'Security-Society-at-LSU/omgui' && github.ref == 'refs/heads/main'
    permissions:
      contents: write
      id-token: write
      attestations: write
    runs-on: ubuntu-24.04
    steps: []
`);
  assert.deepEqual(checkWorkflow('.github/workflows/release.yml', release, documents), []);
  const widened = parse(`
on:
  push:
    branches: [main]
permissions:
  contents: read
jobs:
  publish:
    if: github.repository == 'Security-Society-at-LSU/omgui' && github.ref == 'refs/heads/main'
    permissions:
      contents: write
      id-token: write
      attestations: write
      packages: write
    runs-on: ubuntu-24.04
    steps: []
`);
  assert.ok(checkWorkflow('.github/workflows/release.yml', widened, documents).some(item => item.id === 'workflow:publication-permissions'));
  const ungated = parse(`
on:
  push:
    branches: [main]
permissions:
  contents: read
jobs:
  publish:
    if: always()
    permissions:
      contents: write
      id-token: write
      attestations: write
    runs-on: ubuntu-24.04
    steps: []
`);
  assert.ok(checkWorkflow('.github/workflows/release.yml', ungated, documents).some(item => item.id === 'workflow:publication-permissions'));
});

test('dependabot covers every ecosystem and lockfile with reviewable limits and no auto-merge', () => {
  const lockfiles = ['desktop/package-lock.json'];
  assert.deepEqual(checkDependabot(validDependabot(), lockfiles), []);
  const missing = validDependabot();
  missing.updates = missing.updates.filter(item => item['package-ecosystem'] !== 'gomod');
  assert.ok(checkDependabot(missing, lockfiles).some(item => item.id === 'dependabot:missing-ecosystem'));
  assert.ok(checkDependabot(validDependabot(), ['packages/app/package-lock.json']).some(item => item.id === 'dependabot:lockfile-coverage'));
  const limited = validDependabot();
  limited.updates[0]['open-pull-requests-limit'] = 10;
  assert.ok(checkDependabot(limited, lockfiles).some(item => item.id === 'dependabot:review-limit'));
  const auto = validDependabot();
  Object.assign(auto.updates[0], {'auto-merge': true});
  assert.ok(checkDependabot(auto, lockfiles).some(item => item.id === 'dependabot:auto-merge'));
  const major = validDependabot();
  major.updates[0].groups['cargo-minor-patch']['update-types'] = ['minor', 'major'];
  assert.ok(checkDependabot(major, lockfiles).some(item => item.id === 'dependabot:major-group'));
});

test('repository workflow and dependabot policy pass', () => {
  const root = fileURLToPath(new URL('../..', import.meta.url));
  assert.deepEqual(checkRepository(root), []);
});
