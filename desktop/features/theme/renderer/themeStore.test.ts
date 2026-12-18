import test from 'node:test';
import assert from 'node:assert/strict';
import {createThemeStore} from './themeStore';
import {watchThemeUpdates} from './liveTheme';
import type {ThemeSnapshot} from '../shared/theme';

test('browser themes refresh from workspace events while desktop themes poll local files', t => {
  t.mock.timers.enable({apis: ['setInterval']});
  const events = new EventTarget();
  const reads: string[] = [];
  const browser = watchThemeUpdates(events, false, () => reads.push('browser'), () => reads.push('browser poll'));
  const desktop = watchThemeUpdates(events, true, () => reads.push('desktop event'), () => reads.push('desktop'));
  events.dispatchEvent(new Event('omgui-workspace-changed'));
  assert.deepEqual(reads.splice(0), ['browser']);
  t.mock.timers.tick(500);
  assert.deepEqual(reads.splice(0), ['desktop']);
  browser();
  desktop();
  events.dispatchEvent(new Event('omgui-workspace-changed'));
  t.mock.timers.tick(500);
  assert.deepEqual(reads, []);
});

function snapshot(revision: string): ThemeSnapshot {
  return {revision, active: 'harbor', profileName: 'Default', variant: 'light', values: {'color.accent': '#556677'},
    schemaVersion: 1, recipes: {}, overrides: {}, sources: {}, choices: [], assets: [], notices: []};
}

test('editing during a poll never repaints the old selection over a saved choice', async () => {
  let finish!: (snapshot: ThemeSnapshot) => void;
  const stale = new Promise<ThemeSnapshot>(resolve => { finish = resolve; });
  let count = 0;
  const store = createThemeStore({themeRead: async () => ++count === 1 ? stale : snapshot('new'), themeEdit: async () => {}}, () => false);
  const painted: string[] = [];
  store.subscribe(() => painted.push(store.getSnapshot().snapshot!.revision));
  const initial = store.refresh();
  const edit = store.edit({kind: 'select', id: 'harbor'});
  await Promise.resolve();
  finish(snapshot('old'));
  await Promise.all([initial, edit]);
  assert.deepEqual(painted, ['new']);
});

test('unchanged revisions do not repaint; a failed read retains the last usable theme', async () => {
  let failing = false;
  const store = createThemeStore({themeRead: async (_dark, revision) => {
    if (failing) throw Error('file not readable');
    return revision === 'good' ? null : snapshot('good');
  }, themeEdit: async () => {}}, () => false);
  await store.refresh();
  const good = store.getSnapshot();
  await store.refresh();
  assert.equal(store.getSnapshot(), good);
  failing = true;
  await store.refresh();
  assert.equal(store.getSnapshot().snapshot, good.snapshot);
  assert.match(store.getSnapshot().error!, /not readable/);
  failing = false;
  await store.refresh();
  assert.equal(store.getSnapshot().error, null);
  assert.equal(store.getSnapshot().snapshot, good.snapshot);
});
