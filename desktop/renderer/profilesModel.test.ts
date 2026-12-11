import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ProfileBar, ProfileButton, ProfileSummary} from '../shared/profiles';
import {
  BAR_PLACE_LABELS, buttonBarIds, buttonSourceKind, copyProfileName, deriveControlId, PINNED_COMPOSER_BAR,
  placedButtons, unassignedButtons,
} from './profilesModel';

function button(id: string): ProfileButton {
  return {
    id, label: id, icon: null, tooltip: null, keys: null, iconOnly: false,
    steps: [`notify: ${id}`], script: null, file: null,
  };
}

function bar(id: string, place: ProfileBar['place'], buttons: string[]): ProfileBar {
  return {id, place, buttons};
}

test('control IDs derive from lowercase words like the Rust button editor', () => {
  assert.equal(deriveControlId('Print hello!'), 'print-hello');
  assert.equal(deriveControlId('  Deploy -- staging  '), 'deploy-staging');
  assert.equal(deriveControlId('Ünicode 2'), 'nicode-2');
  assert.equal(deriveControlId('???'), '');
});

test('profile labels, button sources and bar membership come from the snapshot', () => {
  const profiles: ProfileSummary[] = [{slug: 'work', name: 'Deep work', isActive: true}];
  assert.equal(copyProfileName(profiles, 'work'), 'Deep work copy');
  assert.equal(copyProfileName(profiles, 'gone'), 'gone copy');
  assert.equal(buttonSourceKind({steps: [], script: 'print(1)', file: null}), 'script');
  assert.equal(buttonSourceKind({steps: [], script: null, file: 'a.rhai'}), 'file');
  assert.equal(buttonSourceKind({steps: ['open: files'], script: null, file: null}), 'steps');
  const bars = [bar('top', 'topbar', ['a', 'b']), bar('side', 'tile', ['a'])];
  assert.deepEqual(buttonBarIds(bars, 'a'), ['top', 'side']);
  assert.deepEqual(buttonBarIds(bars, 'b'), ['top']);
  assert.deepEqual(unassignedButtons(bars, [button('a'), button('b'), button('c')]).map(item => item.id), ['c']);
});

test('placed buttons put the pinned composer bar first and show a button once', () => {
  const buttons = [button('a'), button('b'), button('c')];
  const bars = [
    bar('tools', 'composer', ['a']),
    bar(PINNED_COMPOSER_BAR, 'composer', ['c', 'a']),
    bar('top', 'topbar', ['b']),
    bar('missing', 'composer', ['nope']),
  ];
  assert.deepEqual(placedButtons(bars, buttons, 'composer').map(item => item.id), ['c', 'a']);
  assert.deepEqual(placedButtons(bars, buttons, 'topbar').map(item => item.id), ['b']);
  assert.deepEqual(placedButtons(bars, buttons, 'tile'), []);
  assert.equal(BAR_PLACE_LABELS.tile, 'Tile');
});
