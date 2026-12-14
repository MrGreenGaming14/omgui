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

test('broken catalogs retain the draft default without hiding live selection changes, then recover', () => {
  const broken = {...old, model: 'old/two', effort: null, models: [], modelUnavailable: 'Invalid models.yml',
    roles: [], roleModels: {}, rolesUnavailable: 'Invalid config.yml'};
  const draft = mergeSessionCatalog({...old, bound: false}, {...broken, bound: false, model: null}, true, true);
  const live = mergeSessionCatalog(old, broken, true, false);
  assert.deepEqual([draft.model, draft.effort], ['old/one', 'high'], 'retain the draft default');
  assert.deepEqual([live.model, live.effort], ['old/two', null], 'accept a changed live selection');
  for (const [isDraft, retained] of [[true, draft], [false, live]] as const) {
    const where = isDraft ? 'draft' : 'live';
    assert.deepEqual(retained.models, old.models, where);
    assert.deepEqual(retained.roleModels, old.roleModels, where);
    const corrected = mergeSessionCatalog(retained, {...retained,
      models: [{id: 'local/new', name: 'New', efforts: []}], roles: [], roleModels: {}}, true, isDraft);
    const plan = buildModelControlPlan({state: corrected, isDraft, draft: isDraft ? {model: 'old/two'} : undefined,
      needsModel: false, hasReset: false, emptyChoice: '\0', resetChoice: '\0reset'});
    assert.equal(plan.effectiveModel, 'old/two', where);
    assert.equal(plan.manualModel, false, where);
    assert.equal(plan.displayLabels.get('local/new'), 'New', where);
    assert.equal(plan.displayLabels.has('old/one'), false, where);
    assert.deepEqual(corrected.roles, [], where);
  }
});

test('model validation errors retain field or YAML location, never the IPC wrapper or source excerpt', () => {
  const prefix = "Error invoking remote method 'omgui:modelsSettings': Error: ";
  const text = modelErrorText(new Error(`${prefix}/path/models.yml does not parse: invalid value at line 5 column 7\n apiKey: sensitive`));
  assert.match(text, /models\.yml.*line 5, column 7/);
  assert.doesNotMatch(text, /sensitive|omgui:|remote method/);
  assert.equal(modelErrorText(`Error: ${prefix}Choose a provider ID`), 'Choose a provider ID');
  assert.doesNotMatch(modelErrorText(`${prefix}models.yml: apiKey: sensitive`), /sensitive/);
});
