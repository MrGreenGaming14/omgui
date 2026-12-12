import assert from 'node:assert/strict';
import {test} from 'node:test';
import {startSessionInWorkspace} from './sessionStart';

const old = '/checkout/old';
const replacement = '/checkout/replacement';

function workspace(folder: string | null, available: boolean) {
  const launches: [string, string | undefined][] = [];
  const repairs: [string, string | null, string][] = [];
  const dialogs: string[] = [];
  const details: string[] = [];
  const state = {folder, available, choice: null as string | null, confirm: false, authorized: true, navigateWhileChoosing: false};
  return {
    launches, repairs, dialogs, details, state,
    start(project?: string) {
      return startSessionInWorkspace({
        projectSessionFolder: async () => ({folder: state.folder, available: state.available}),
        async repairProjectFolder(_data, name, expected, selected) {
          repairs.push([name, expected, selected]);
          state.folder = selected;
          state.available = true;
          return selected;
        },
        async startSession(_data, _harness, cwd, _choices, name) {
          launches.push([cwd, name]);
          return 'new-session';
        },
      }, '/profile', {
        authorized: () => state.authorized,
        async choose(title) {
          dialogs.push(title);
          if (state.navigateWhileChoosing) state.authorized = false;
          return state.choice;
        },
        async confirmRepair({title, detail}) {
          dialogs.push(title);
          details.push(detail);
          return state.confirm;
        },
      }, 'omp', undefined, project);
    },
  };
}

test('a saved project bypasses the folder chooser; a standalone chat needs a folder choice', async () => {
  const w = workspace(old, true);
  assert.deepEqual(await w.start('Orchard'), {status: 'started', session: 'new-session'});
  assert.deepEqual(w.launches, [[old, 'Orchard']]);
  assert.deepEqual(w.dialogs, []);
  assert.deepEqual(await w.start(), {status: 'canceled'});
  w.state.choice = replacement;
  assert.deepEqual(await w.start(), {status: 'started', session: 'new-session'});
  assert.deepEqual(w.launches, [[old, 'Orchard'], [replacement, undefined]]);
});

test('canceling either missing-project dialog neither saves a folder nor starts a chat', async () => {
  const w = workspace(old, false);
  assert.deepEqual(await w.start('Orchard'), {status: 'canceled'});
  assert.match(w.details[0] ?? '', /Configured folder: \/checkout\/old/);
  assert.deepEqual(w.dialogs, ['Project folder unavailable']);
  w.state.confirm = true;
  assert.deepEqual(await w.start('Orchard'), {status: 'canceled'});
  assert.deepEqual(w.dialogs.slice(1), ['Project folder unavailable', 'Choose a replacement project folder']);
  assert.deepEqual(w.repairs, []);
  assert.deepEqual(w.launches, []);
});

test('replacement persists the exact chosen folder but can only launch on a later explicit start', async () => {
  const w = workspace(null, false);
  w.state.confirm = true;
  w.state.choice = replacement;
  assert.deepEqual(await w.start('Orchard'), {status: 'project-repaired', folder: replacement});
  assert.deepEqual(w.repairs, [['Orchard', null, replacement]]);
  assert.deepEqual(w.launches, []);
  assert.deepEqual(await w.start('Orchard'), {status: 'started', session: 'new-session'});
  assert.deepEqual(w.launches, [[replacement, 'Orchard']]);
});

test('a replacement confirmed for a stale renderer has no side effects', async () => {
  const w = workspace(old, false);
  w.state.confirm = true;
  w.state.choice = replacement;
  w.state.navigateWhileChoosing = true;
  assert.deepEqual(await w.start('Orchard'), {status: 'canceled'});
  assert.deepEqual(w.repairs, []);
  assert.deepEqual(w.launches, []);
});
