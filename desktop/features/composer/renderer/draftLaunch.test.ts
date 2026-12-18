import assert from 'node:assert/strict';
import {test} from 'node:test';
import {
  applyHarnessProbe, draftHarness, draftLaunchReadiness, draftModelReady, recordDraftModelReady, type DraftScope,
} from './draftLaunch';

const readyOmp = {id: 'omp', unavailableReason: null};
const incompatibleOmp2 = {id: 'omp2', unavailableReason: "/bin/omp: doesn't stream omp2's DOM: Unknown command: set_dom_subscription"};

test('draft readiness never treats a deferred or failed harness check as ready', () => {
  const deferredOmp2 = {id: 'omp2', unavailableReason: null, deferred: true as const};
  const readyOmp = {id: 'omp', unavailableReason: null};
  assert.equal(draftHarness([deferredOmp2], ''), '');
  assert.equal(draftHarness([deferredOmp2, readyOmp], ''), 'omp');
  assert.equal(draftHarness([deferredOmp2, readyOmp], 'omp2'), 'omp2');
  const base = {harnesses: [deferredOmp2, readyOmp], loadFailed: false, starting: false, modelReady: true};
  assert.equal(draftLaunchReadiness({...base, harness: 'omp2'}).ready, false);
  assert.match(draftLaunchReadiness({...base, harness: 'omp2'}).block ?? '', /not been checked/);
  assert.equal(draftLaunchReadiness({...base, harness: 'omp2', harnessCheck: {id: 'omp2', status: 'checking'}}).ready, false);
  assert.equal(draftLaunchReadiness({...base, harness: 'omp2', harnessCheck: {id: 'omp2', status: 'failed', message: 'IPC failed'}}).ready, false);
  assert.match(draftLaunchReadiness({...base, harness: 'omp2', harnessCheck: {id: 'omp2', status: 'failed', message: 'IPC failed'}}).block ?? '', /IPC failed/);
  const readyOmp2 = {id: 'omp2', unavailableReason: null};
  assert.equal(draftLaunchReadiness({...base, harness: 'omp2', harnesses: [readyOmp2, readyOmp],
    harnessCheck: {id: 'omp2', status: 'failed', message: 'IPC failed'}}).ready, false, 'a failed retry never leaves a ready row launchable');
  assert.equal(draftLaunchReadiness({...base, harness: 'omp', modelReady: false}).ready, false);
  assert.equal(draftLaunchReadiness({...base, harness: 'omp', modelReady: true}).ready, true);
});

test('an unavailable omp2 probe stays selected and blocked until the user chooses another harness', () => {
  const deferredOmp2 = {id: 'omp2', unavailableReason: null, deferred: true as const};
  const update = applyHarnessProbe([deferredOmp2, readyOmp], 'omp2', [incompatibleOmp2]);
  assert.equal(update.harnessCheck, undefined);
  assert.equal(update.harnesses?.find(row => row.id === 'omp2')?.deferred, undefined);
  assert.equal(draftHarness(update.harnesses, 'omp2'), 'omp2');
  const base = {harnesses: update.harnesses, loadFailed: false, starting: false, modelReady: true};
  assert.equal(draftLaunchReadiness({...base, harness: 'omp2'}).ready, false);
  assert.match(draftLaunchReadiness({...base, harness: 'omp2'}).block ?? '', /unavailable/);
  assert.equal(draftHarness(update.harnesses, 'omp'), 'omp');
  assert.equal(draftLaunchReadiness({...base, harness: 'omp'}).ready, true);
});

test('a failed omp2 probe is never ready and an explicit retry can recover it', () => {
  const deferredOmp2 = {id: 'omp2', unavailableReason: null, deferred: true as const};
  const initial = [deferredOmp2, readyOmp];
  const base = {harnesses: initial, loadFailed: false, starting: false, modelReady: true};
  const failed = applyHarnessProbe(initial, 'omp2', null, 'IPC failed');
  assert.equal(failed.harnesses, initial);
  assert.equal(failed.harnessCheck?.status, 'failed');
  assert.match(failed.harnessCheck?.message ?? '', /IPC failed/);
  assert.equal(draftHarness(failed.harnesses, 'omp2'), 'omp2');
  assert.equal(draftLaunchReadiness({...base, harness: 'omp2', harnessCheck: failed.harnessCheck}).ready, false);
  const unresolved = applyHarnessProbe(initial, 'omp2', [deferredOmp2]);
  assert.equal(unresolved.harnessCheck?.status, 'failed');
  assert.equal(draftHarness(unresolved.harnesses, 'omp2'), 'omp2');
  assert.equal(draftLaunchReadiness({...base, harness: 'omp2', harnessCheck: unresolved.harnessCheck}).ready, false);
  const readyOmp2 = {id: 'omp2', unavailableReason: null};
  const recovered = applyHarnessProbe(initial, 'omp2', [readyOmp2]);
  assert.equal(recovered.harnessCheck, undefined);
  assert.equal(draftHarness(recovered.harnesses, 'omp2'), 'omp2');
  assert.equal(draftLaunchReadiness({...base, harness: 'omp2', harnesses: recovered.harnesses}).ready, true);
});

test('model readiness stays scoped to the current draft object identity', () => {
  const first: DraftScope = {harness: 'omp', project: 'alpha', workspaceRevision: 1};
  const second: DraftScope = {harness: 'omp', project: 'alpha', workspaceRevision: 2};
  const other: DraftScope = {harness: 'omp', project: 'beta', workspaceRevision: 1};
  const state = recordDraftModelReady(undefined, first, first, true);
  assert.equal(draftModelReady(state, first), true);
  assert.equal(draftModelReady(state, second), false);
  const stale = recordDraftModelReady(state, second, first, true);
  assert.equal(stale, state);
  assert.equal(draftModelReady(stale, second), false);
  const ready = recordDraftModelReady(stale, second, second, true);
  assert.equal(draftModelReady(ready, second), true);
  assert.equal(draftModelReady(ready, first), false);
  assert.equal(draftModelReady(recordDraftModelReady(ready, second, second, false), second), false);
  assert.equal(draftModelReady(ready, other), false);
});
