import assert from 'node:assert/strict';
import {test} from 'node:test';
import {setImmediate} from 'node:timers/promises';
import type {SessionControlState} from '../shared/sessionControls';
import {modelErrorText} from './modelError';
import {createControlChanges} from './controlChanges';
import {buildModelControlPlan} from './modelIdentity';
import {createCatalogWatches, createSessionCatalogWatch, invalidateModelCatalog, mergeSessionCatalog} from './sessionCatalog';

test('model changes lock only the affected session and refresh its catalog for every mounted picker', async () => {
  const changes = createControlChanges(async id => id === 'a' ? setImmediate('Effective after resume') : null);
  const updates: string[] = [];
  const watch = (picker: string) => changes.watch('a', (changing, catalog) => {
    if (changing) assert.equal(catalog, false, 'do not refresh the picker before the save completes');
    updates.push(`${picker}:${changing ? 'busy' : catalog ? 'catalog' : 'state'}`);
  });
  const close = watch('composer');
  const result = changes.apply('a', {kind: 'role', value: 'review'});
  const detach = watch('second');
  await assert.rejects(changes.apply('a', {kind: 'model', value: 'other'}), /already changing/);
  await changes.apply('b', {kind: 'model', value: 'other'});
  assert.equal(await result, 'Effective after resume');
  assert.deepEqual(updates, ['composer:busy', 'second:busy', 'composer:catalog', 'second:catalog']);
  close();
  detach();
});

test('only project drafts reload for local model settings changes', async t => {
  t.mock.timers.enable({apis: ['setInterval']});
  let local = 'initial';
  const watch = createCatalogWatches(async project => project === '/repo' ? local : 'global');
  const changes: string[] = [];
  const page = {hidden: false};
  const draft = watch(null, '/repo')(page, () => changes.push('draft'));
  const live = watch('session', '/repo')(page, () => changes.push('live'));
  const global = watch(null, null)(page, () => changes.push('global'));
  await setImmediate();
  assert.deepEqual(changes.splice(0).sort(), ['draft', 'global', 'live']);
  local = 'changed';
  t.mock.timers.tick(1_500);
  await setImmediate();
  assert.deepEqual(changes, ['draft']);
  draft();
  live();
  global();
});

test('chat pickers share visible stamp checks and reload only on change or explicit refresh', async t => {
  t.mock.timers.enable({apis: ['setInterval']});
  let stamp = 'original';
  let reads = 0;
  const watch = createSessionCatalogWatch(async () => { reads++; return stamp; });
  const changes: string[] = [];
  const detach = watch({hidden: true}, () => changes.push('draft'));
  const close = watch({hidden: false}, () => changes.push('live'));
  await setImmediate();
  assert.equal(reads, 1);
  assert.deepEqual(changes.splice(0), ['draft', 'live']);
  async function poll() { t.mock.timers.tick(1_500); await setImmediate(); }
  await poll();
  assert.equal(reads, 2);
  assert.deepEqual(changes, []);
  stamp = 'external';
  await poll();
  assert.deepEqual(changes.splice(0), ['draft', 'live']);
  invalidateModelCatalog();
  assert.deepEqual(changes.splice(0), ['draft', 'live']);
  close();
  await poll();
  assert.equal(reads, 3, 'no visible chat');
  detach();
  invalidateModelCatalog();
  assert.deepEqual(changes, []);
});

test('a completed save wins over an earlier outstanding stamp and does not cause a second reload', async t => {
  t.mock.timers.enable({apis: ['setInterval']});
  let stamp = 'stale';
  const watch = createSessionCatalogWatch(async () => stamp);
  const updates: string[] = [];
  const close = watch({hidden: false}, error => updates.push(error));
  stamp = 'saved';
  invalidateModelCatalog(stamp);
  await setImmediate();
  t.mock.timers.tick(1_500);
  await setImmediate();
  assert.deepEqual(updates, ['']);
  stamp = 'too late';
  t.mock.timers.tick(1_500);
  close();
  await setImmediate();
  assert.deepEqual(updates, ['']);
});

test('a broken stamp source reports once and resumes even when corrected to the original version', async t => {
  t.mock.timers.enable({apis: ['setInterval']});
  let broken = false;
  const watch = createSessionCatalogWatch(async () => {
    if (broken) throw new Error('Cannot locate omp model settings');
    return 'same';
  });
  const updates: string[] = [];
  const close = watch({hidden: false}, error => updates.push(error));
  await setImmediate();
  for (const failure of [true, true, false]) {
    broken = failure;
    t.mock.timers.tick(1_500);
    await setImmediate();
  }
  assert.deepEqual(updates, ['', 'Cannot watch model settings. Cannot locate omp model settings', '']);
  close();
});

const old: SessionControlState = {
  harness: 'omp', model: 'old/one', role: null, effort: 'high', effortSupported: true, mode: 'normal',
  planRequiresAsk: true, planUnavailable: null, permission: null, delegatedAccess: null, permissions: [],
  models: [{id: 'old/one', name: 'One', efforts: ['high']}, {id: 'old/two', name: 'Two', efforts: []}],
  roles: ['review'], roleModels: {review: {model: 'old/one', effort: null}}, bound: true, modelPending: false,
  permissionOnResume: false, modelUnavailable: null, rolesUnavailable: null,
};

for (const isDraft of [false, true]) {
  test(`${isDraft ? 'draft' : 'live'} chat keeps its model through malformed settings and picks up corrected options`, () => {
    const previous = {...old, bound: !isDraft};
    const broken = mergeSessionCatalog(previous, {...previous, model: isDraft ? null : 'old/two', effort: null,
      models: [], modelUnavailable: 'Invalid models.yml', roles: [], roleModels: {}, rolesUnavailable: 'Invalid config.yml'}, true, isDraft);
    assert.equal(broken.model, isDraft ? 'old/one' : 'old/two', 'keep draft default but accept a new live selection');
    assert.equal(broken.effort, isDraft ? 'high' : null);
    assert.equal(broken.models, previous.models);
    assert.equal(broken.roleModels, previous.roleModels);
    const corrected = mergeSessionCatalog(broken, {...broken,
      models: [{id: 'local/new', name: 'New', efforts: []}], roles: [], roleModels: {}}, true, isDraft);
    const plan = buildModelControlPlan({state: corrected, isDraft, draft: isDraft ? {model: 'old/two'} : undefined,
      needsModel: false, hasReset: false, emptyChoice: '\0', resetChoice: '\0reset'});
    assert.equal(plan.effectiveModel, 'old/two');
    assert.equal(plan.manualModel, false);
    assert.equal(plan.displayLabels.get('local/new'), 'New');
    assert.equal(plan.displayLabels.has('old/one'), false);
    assert.deepEqual(corrected.roles, []);
  });
}

test('model validation errors retain field or YAML location, never the IPC wrapper or source excerpt', () => {
  const prefix = "Error invoking remote method 'omgui:modelsSettings': Error: ";
  const text = modelErrorText(new Error(`${prefix}/path/models.yml does not parse: invalid value at line 5 column 7\n apiKey: sensitive`));
  assert.match(text, /models\.yml.*line 5, column 7/);
  assert.doesNotMatch(text, /sensitive|omgui:|remote method/);
  assert.equal(modelErrorText(`Error: ${prefix}Choose a provider ID`), 'Choose a provider ID');
  assert.doesNotMatch(modelErrorText(`${prefix}models.yml: apiKey: sensitive`), /sensitive/);
});

test('a project watch ignores global saved revisions and keeps its own stamp baseline', async t => {
  t.mock.timers.enable({apis: ['setInterval']});
  let globalStamp = 'g1';
  let projectStamp = 'p1';
  const watch = createCatalogWatches(async project => project ? projectStamp : globalStamp);
  const globalWatch = watch(null, null);
  const projectWatch = watch(null, '/repo');
  const globalChanges: string[] = [];
  const projectChanges: string[] = [];
  const closeGlobal = globalWatch({hidden: false}, error => globalChanges.push(error));
  const closeProject = projectWatch({hidden: false}, error => projectChanges.push(error));
  await setImmediate();
  assert.deepEqual(globalChanges.splice(0), ['']);
  assert.deepEqual(projectChanges.splice(0), ['']);
  globalStamp = 'g2';
  invalidateModelCatalog('g2');
  await setImmediate();
  assert.deepEqual(globalChanges.splice(0), ['']);
  assert.deepEqual(projectChanges.splice(0), ['']);
  t.mock.timers.tick(1_500);
  await setImmediate();
  assert.deepEqual(globalChanges, []);
  assert.deepEqual(projectChanges, [], 'the project baseline keeps its own stamp, not the global save detail');
  projectStamp = 'p2';
  t.mock.timers.tick(1_500);
  await setImmediate();
  assert.deepEqual(projectChanges.splice(0), ['']);
  projectStamp = 'p3';
  invalidateModelCatalog();
  await setImmediate();
  assert.deepEqual(projectChanges.splice(0), ['']);
  t.mock.timers.tick(1_500);
  await setImmediate();
  assert.deepEqual(projectChanges, [], 'explicit refresh updates the project baseline without a second reload');
  closeProject();
  closeGlobal();
});

test('a project refresh discards an earlier project stamp read', async t => {
  t.mock.timers.enable({apis: ['setInterval']});
  let resolveStamp: (value: string) => void = () => {};
  let pending = true;
  const watch = createSessionCatalogWatch(() => {
    if (pending) {
      pending = false;
      return new Promise<string>(resolve => { resolveStamp = resolve; });
    }
    return Promise.resolve('fresh');
  }, {projectScoped: true});
  const changes: string[] = [];
  const close = watch({hidden: false}, error => changes.push(error));
  await setImmediate();
  assert.deepEqual(changes, [], 'initial stamp read is still pending');
  invalidateModelCatalog('global-save');
  resolveStamp('stale');
  await setImmediate();
  assert.deepEqual(changes, [''], 'the refresh establishes the fresh baseline before reading the catalog');
  t.mock.timers.tick(1_500);
  await setImmediate();
  assert.deepEqual(changes, [''], 'stale project stamp neither publishes nor replaces the baseline');
  close();
});

test('a project watch clears an error and retries its stamp on explicit refresh', async t => {
  t.mock.timers.enable({apis: ['setInterval']});
  let broken = true;
  const watch = createSessionCatalogWatch(async () => {
    if (broken) throw new Error('Cannot locate omp model settings');
    return 'p1';
  }, {projectScoped: true});
  const updates: string[] = [];
  const close = watch({hidden: false}, error => updates.push(error));
  await setImmediate();
  assert.deepEqual(updates, ['Cannot watch model settings. Cannot locate omp model settings']);
  broken = false;
  invalidateModelCatalog();
  await setImmediate();
  assert.deepEqual(updates, ['Cannot watch model settings. Cannot locate omp model settings', '']);
  t.mock.timers.tick(1_500);
  await setImmediate();
  assert.deepEqual(updates, ['Cannot watch model settings. Cannot locate omp model settings', ''],
    'successful refresh establishes the baseline without a second reload');
  close();
});

test('a project refresh establishes its baseline before reading the catalog', async t => {
  t.mock.timers.enable({apis: ['setInterval']});
  let projectStamp = 'p1';
  const watch = createSessionCatalogWatch(async () => projectStamp, {projectScoped: true});
  const changes: string[] = [];
  let initial = true;
  const close = watch({hidden: false}, error => {
    changes.push(error);
    if (!initial) projectStamp = 'p2';
    initial = false;
  });
  await setImmediate();
  assert.deepEqual(changes.splice(0), ['']);
  invalidateModelCatalog();
  await setImmediate();
  assert.deepEqual(changes.splice(0), ['']);
  t.mock.timers.tick(1_500);
  await setImmediate();
  assert.deepEqual(changes.splice(0), [''], 'an edit during the catalog read is observed by the next poll');
  close();
});
