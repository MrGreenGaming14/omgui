import assert from 'node:assert/strict';
import {test} from 'node:test';
import {setImmediate} from 'node:timers/promises';
import type {SessionControlState} from '../shared/sessionControls';
import {modelErrorText} from './modelError';
import {buildModelControlPlan} from './modelIdentity';
import {createSessionCatalogWatch, mergeSessionCatalog} from './sessionCatalog';

test('chat pickers share visible stamp checks and reload only on change or explicit refresh', async t => {
  t.mock.timers.enable({apis: ['setInterval']});
  const events = new EventTarget();
  let stamp = 'original';
  let reads = 0;
  const watch = createSessionCatalogWatch(events, async () => { reads++; return stamp; });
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
  events.dispatchEvent(new Event('omgui:modelsRefresh'));
  assert.deepEqual(changes.splice(0), ['draft', 'live']);
  close();
  await poll();
  assert.equal(reads, 3, 'no visible chat');
  detach();
  events.dispatchEvent(new Event('omgui:modelsRefresh'));
  assert.deepEqual(changes, []);
});

test('a completed save wins over an earlier outstanding stamp and does not cause a second reload', async t => {
  t.mock.timers.enable({apis: ['setInterval']});
  const events = new EventTarget();
  let stamp = 'stale';
  const watch = createSessionCatalogWatch(events, async () => stamp);
  const updates: string[] = [];
  const close = watch({hidden: false}, error => updates.push(error));
  stamp = 'saved';
  events.dispatchEvent(new CustomEvent('omgui:modelsRefresh', {detail: stamp}));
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
  const watch = createSessionCatalogWatch(new EventTarget(), async () => {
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
