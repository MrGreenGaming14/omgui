import assert from 'node:assert/strict';
import test from 'node:test';
import type {SessionControlState} from '../shared/sessionControls';
import {missingOmpDefault, ompDraftChoiceAvailable, ompDraftReadiness} from './draftModel';
import {mergeSessionCatalog} from './sessionCatalog';

test('only the omp probe diagnosing a missing default blocks the default launch', () => {
  const diagnostic = 'omp RPC connection failed: the harness exited (exit status: 1): No default model selected. Use /login…';
  assert.equal(missingOmpDefault('omp', diagnostic), true);
  assert.equal(missingOmpDefault('codex', diagnostic), false);
  assert.equal(missingOmpDefault('omp', 'Timed out reading the model catalog'), false);
  assert.equal(missingOmpDefault('omp', null), false);
});

const readyState: SessionControlState = {
  harness: 'omp', model: 'provider/default', role: null, effort: null, effortSupported: true, mode: 'normal',
  planRequiresAsk: true, planUnavailable: null, permission: null, delegatedAccess: null, permissions: [],
  models: [{id: 'provider/default', name: 'Default', efforts: []}, {id: 'provider/other', name: 'Other', efforts: []}],
  roles: ['review'], roleModels: {review: {model: 'provider/other', effort: null}},
  bound: false, modelPending: false, permissionOnResume: false, modelUnavailable: null, rolesUnavailable: null,
};

test('draft readiness requires a successful full catalog and an effective available choice', () => {
  assert.deepEqual(ompDraftReadiness('omp', readyState, undefined, false, false), {ready: true, needsModel: false});
  assert.equal(ompDraftReadiness('omp', readyState, undefined, true, false).ready, false, 'pending catalog');
  assert.equal(ompDraftReadiness('omp', readyState, undefined, false, true).ready, false, 'failed full read');
  assert.equal(ompDraftReadiness('omp', {...readyState, modelUnavailable: 'Invalid models.yml'}, undefined, false, false).ready, false);
  assert.equal(ompDraftReadiness('omp', {...readyState, rolesUnavailable: 'Invalid config.yml'}, undefined, false, false).ready, false);
  assert.equal(ompDraftReadiness('omp', {...readyState, modelPending: true}, undefined, false, false).ready, false);
  assert.deepEqual(ompDraftReadiness('omp', undefined, undefined, false, false), {ready: false, needsModel: false});
  assert.equal(ompDraftReadiness('codex', readyState, undefined, false, false).ready, false);
  assert.equal(ompDraftReadiness('omp', {...readyState, harness: 'codex'}, undefined, false, false).ready, false);
});

test('manual choices never bypass a rejected or unavailable catalog', () => {
  const rejected = {...readyState, modelUnavailable: 'No default model selected. Use /login…'};
  assert.equal(ompDraftChoiceAvailable(rejected, {model: 'provider/other'}), true);
  assert.equal(ompDraftReadiness('omp', rejected, {model: 'provider/other'}, false, false).ready, false);
  assert.equal(ompDraftReadiness('omp', rejected, {role: 'review'}, false, false).ready, false);
  assert.equal(ompDraftReadiness('omp', {...readyState, rolesUnavailable: 'Timed out'}, {model: 'provider/other'}, false, false).ready, false);
});

test('a successful catalog without a default accepts only valid model or role choices', () => {
  const noDefault = {...readyState, model: null};
  assert.deepEqual(ompDraftReadiness('omp', noDefault, undefined, false, false), {ready: false, needsModel: true});
  assert.deepEqual(ompDraftReadiness('omp', noDefault, {model: 'provider/other'}, false, false), {ready: true, needsModel: false});
  assert.equal(ompDraftReadiness('omp', noDefault, {model: 'provider/missing'}, false, false).ready, false);
  assert.equal(ompDraftReadiness('omp', noDefault, {model: 'local'}, false, false).ready, false);
  assert.equal(ompDraftReadiness('omp', noDefault, {role: 'review'}, false, false).ready, true);
  assert.equal(ompDraftReadiness('omp', noDefault, {role: 'missing'}, false, false).ready, false);
  assert.equal(ompDraftReadiness('omp', {...noDefault, roleModels: {}}, {role: 'review'}, false, false).ready, false);
  assert.equal(ompDraftReadiness('omp', {...readyState, models: []}, undefined, false, false).ready, false,
    'an unlisted default is not available');
  assert.equal(ompDraftReadiness('omp', {...readyState, models: []}, {model: 'provider/other'}, false, false).ready, false,
    'an unlisted explicit model is not available');
  assert.equal(ompDraftReadiness('omp', {...readyState, models: []}, {role: 'review'}, false, false).ready, false,
    'a role model missing from the catalog is not available');
  assert.equal(ompDraftReadiness('omp', {...readyState, roleModels: {review: {model: 'provider/gone', effort: null}}},
    {role: 'review'}, false, false).ready, false, 'a listed role whose model is gone is not available');
});

test('a failed full read after good state blocks even when merge preserves display, and retry restores readiness', () => {
  const broken = mergeSessionCatalog(readyState, {...readyState, models: [], modelUnavailable: 'Invalid models.yml',
    roles: [], roleModels: {}, rolesUnavailable: 'Invalid config.yml'}, true, true);
  assert.equal(broken.models, readyState.models);
  assert.equal(broken.model, readyState.model);
  assert.equal(broken.modelUnavailable, null);
  assert.equal(ompDraftReadiness('omp', broken, {model: 'provider/other'}, false, true).ready, false);
  assert.equal(ompDraftReadiness('omp', readyState, undefined, false, false).ready, true);
});

test('a stale default, model or role choice is not ready after the catalog removes it', () => {
  const shrunk = {...readyState, models: [{id: 'provider/default', name: 'Default', efforts: []}]};
  assert.equal(ompDraftChoiceAvailable(shrunk, {model: 'provider/other'}), false);
  assert.equal(ompDraftReadiness('omp', shrunk, {model: 'provider/other'}, false, false).ready, false);
  assert.equal(ompDraftChoiceAvailable({...shrunk, model: 'provider/other'}, undefined), false);
  assert.equal(ompDraftReadiness('omp', {...shrunk, model: 'provider/other'}, undefined, false, false).ready, false);
  assert.equal(ompDraftChoiceAvailable({...shrunk, roleModels: {review: {model: 'provider/other', effort: null}}}, {role: 'review'}), false);
  assert.equal(ompDraftReadiness('omp', {...shrunk, roleModels: {review: {model: 'provider/other', effort: null}}}, {role: 'review'}, false, false).ready, false);
});
