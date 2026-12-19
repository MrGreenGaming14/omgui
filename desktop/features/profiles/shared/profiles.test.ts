import assert from 'node:assert/strict';
import {test} from 'node:test';
import {isValidControlId, isValidProfileSlug, type ProfileButton, type ProfileLayout, type ProfilesSnapshot} from './api';
import {
  parsePreparedButton, parseProfileButtonContext, parseProfileCreateResult, parseProfileLayout,
  parseProfilesSnapshot,
} from './profiles';
import {profilesRequests} from './wiring';

const layout: ProfileLayout = {
  main: {
    split: 'row', ratio: 0.3,
    a: {tabs: ['sidebar'], active: 0},
    b: {tabs: ['chat', 'files'], active: 1},
  },
  hidden: [],
  windows: [],
};

const button: ProfileButton = {
  id: 'run', label: 'Run', icon: null, tooltip: null, keys: null, iconOnly: false,
  actions: [{kind: 'open', value: 'files'}], legacy: null,
};

const snapshot: ProfilesSnapshot = {
  activeSlug: 'work',
  profiles: [{slug: 'work', name: 'Work', isActive: true}, {slug: 'default', name: 'Default', isActive: false}],
  active: {
    slug: 'work', name: 'Work', origin: 'imported', layout,
    bars: [{id: 'top', place: 'topbar', buttons: ['run']}],
    buttons: [button],
  },
  activeError: null,
  notices: ['A profile warning'],
};

function clone(value: ProfilesSnapshot): ProfilesSnapshot {
  return structuredClone(value);
}

test('profile snapshots round-trip and every control id must be a lowercase slug', () => {
  assert.deepEqual(parseProfilesSnapshot(clone(snapshot)), snapshot);
  assert.equal(isValidControlId('button-1'), true);
  assert.equal(isValidControlId('Button'), false);
  assert.equal(isValidControlId(''), false);
  assert.equal(isValidProfileSlug('work'), true);
  for (const reserved of ['con', 'nul', 'com1', 'lpt9']) assert.equal(isValidProfileSlug(reserved), false, reserved);
  assert.throws(() => parseProfilesSnapshot({...clone(snapshot), activeSlug: 'Work'}), /Invalid profile slug/);
  assert.throws(() => parseProfilesSnapshot({...clone(snapshot), activeSlug: 'con'}), /Invalid profile slug/);
  assert.throws(() => parseProfilesSnapshot({...clone(snapshot), extra: true}), /Invalid profiles snapshot/);
});

test('stored labels pass through, while a new button label must be single-line text', () => {
  const stored = clone(snapshot);
  stored.active!.buttons = [{...button, label: 'Line one\nLine two'}];
  assert.equal(parseProfilesSnapshot(stored).active?.buttons[0].label, 'Line one\nLine two');

  const edited = {
    previousId: null, button: {...button, label: 'Line one\nLine two'}, bars: [] as string[],
  };
  assert.throws(() => profilesRequests.profilesSaveButton.parse([edited]), /Invalid profile name/);
});

test('button edits accept only bounded, guarded actions and never legacy code', () => {
  const save = (change: object) =>
    profilesRequests.profilesSaveButton.parse([{previousId: null, button: {...button, ...change}, bars: []}]);
  assert.deepEqual(save({})[0].button.actions, [{kind: 'open', value: 'files'}]);
  for (const when of ['session', 'no-session', 'project', 'no-project', 'busy', 'idle']) {
    const actions = [{kind: 'set', key: 'color.accent', value: 'blue', when}];
    assert.deepEqual(save({actions})[0].button.actions, actions);
  }
  const actions = Array.from({length: 64}, () => ({kind: 'notify', value: 'hi'}));
  assert.deepEqual(save({actions})[0].button.actions, actions);
  assert.throws(() => save({actions: [...actions, actions[0]]}), /Invalid button actions/);
  const large = Array.from({length: 5}, () => ({kind: 'shell', value: 'é'.repeat(32 * 1024)}));
  assert.throws(() => save({actions: large}), /256 KiB/);
  assert.throws(() => save({actions: []}), /actions only/);
  assert.throws(() => save({actions: [], legacy: 'print(1)'}), /Legacy/);
  for (const field of ['steps', 'script', 'file']) assert.throws(() => save({[field]: 'code'}), /Invalid profile button/);
  for (const bad of [
    {kind: 'command', value: '  button.other'}, {kind: 'command', value: ''},
    {kind: 'open', value: 'files', when: 'busy || project'}, {kind: 'prompt', value: 'hi', when: null},
    {kind: 'set', value: 'x'}, {kind: 'notify', value: 'x', key: 'extra'},
    {kind: 'script', value: 'print(1)'}, {kind: 'shell', value: 'x'.repeat(65537)},
  ]) assert.throws(() => save({actions: [bad]}), TypeError);
  assert.throws(() => save({id: 'Run'}), /Invalid button ID/);
  assert.deepEqual(profilesRequests.profilesDeleteButton.parse(['run']), ['run']);
  const stored = clone(snapshot);
  stored.active!.buttons = [{...button, actions: [], legacy: 'print(1)'}];
  assert.deepEqual(parseProfilesSnapshot(stored), stored);
  stored.active!.buttons[0].actions = button.actions;
  assert.throws(() => parseProfilesSnapshot(stored), /actions only/);
});

test('profile layouts are bounded and ratios are clamped to the Electron limits', () => {
  const split = {split: 'row' as const, ratio: 0.99, a: {tabs: ['sidebar'], active: 0}, b: {tabs: ['chat'], active: 0}};
  assert.deepEqual(parseProfileLayout({...layout, main: split}).main, {...split, ratio: 0.95});
  assert.throws(() => parseProfileLayout({...layout, main: {...split, ratio: 1}}), /Invalid layout ratio/);
  assert.throws(() => parseProfileLayout({...layout, main: {tabs: [], active: 0}}), /Invalid layout tabs/);
  assert.throws(() => parseProfileLayout({...layout, main: {tabs: ['chat'], active: 1}}), /active tab index/);
  const many = Array.from({length: 64}, (_, index) => `tab${index}`);
  assert.throws(() => parseProfileLayout({
    ...layout,
    main: {split: 'row', ratio: 0.5, a: {tabs: many, active: 0}, b: {tabs: ['chat'], active: 0}},
  }), /too many tiles/);
  assert.throws(() => parseProfileLayout({
    ...layout,
    hidden: [{tabs: ['btw'], active: 0, beside: '', besideEnd: null, axis: 'row', after: true, ratio: 0.5}],
  }), /Invalid hidden anchor/);
  assert.throws(() => parseProfileLayout({...layout, hidden: [{tabs: []}]}), /Invalid hidden stack/);
  assert.throws(() => parseProfileLayout({...layout, windows: [{tab: 'files', width: 0, height: 10}]}),
    /Invalid detached window/);
});

test('profile requests enforce their arity and payload shapes before IPC', () => {
  assert.deepEqual(profilesRequests.profilesSwitch.parse(['work']), ['work']);
  assert.throws(() => profilesRequests.profilesSnapshot.parse([1]), /expects 0 arguments/);
  assert.throws(() => profilesRequests.profilesSwitch.parse(['WORK']), /Invalid profile slug/);
  assert.deepEqual(profilesRequests.profilesSaveBar.parse([{kind: 'add', id: 'top', place: 'composer'}]),
    [{kind: 'add', id: 'top', place: 'composer'}]);
  assert.throws(() => profilesRequests.profilesSaveBar.parse([{kind: 'remove', id: 'top', place: 'tile'}]),
    /Invalid bar removal/);
  assert.throws(() => profilesRequests.profilesSaveBar.parse([{kind: 'move', id: 'top', place: 'dock'}]), /Invalid bar placement/);
  assert.deepEqual(profilesRequests.profilesCreate.parse([{name: ' Work ', sourceSlug: 'default', chatFirstPreview: true}]),
    [{name: 'Work', sourceSlug: 'default', chatFirstPreview: true}]);
  assert.throws(() => profilesRequests.profilesCreate.parse([{name: '', sourceSlug: 'default', chatFirstPreview: true}]),
    /must not be empty/);
  assert.throws(() => profilesRequests.profilesCreate.parse([{name: 'Work', sourceSlug: 'default'}]),
    /Invalid create profile input/);
});

test('create results wrap a parsed snapshot and reject malformed nests', () => {
  assert.deepEqual(parseProfileCreateResult({createdSlug: 'work', snapshot: clone(snapshot)}),
    {createdSlug: 'work', snapshot});
  assert.throws(() => parseProfileCreateResult({createdSlug: 'Work', snapshot: clone(snapshot)}), /Invalid profile slug/);
  assert.throws(() => parseProfileCreateResult({createdSlug: 'work', snapshot: {...clone(snapshot), notices: [1]}}),
    /Invalid profile notices/);
});

test('button context only accepts bounded session and project identifiers, never workspace authority', () => {
  const context = {session: 'local-session', project: 'Work'};
  assert.deepEqual(parseProfileButtonContext(context), context);
  assert.deepEqual(profilesRequests.profilesPrepareButton.parse(['work', 'run', context]), ['work', 'run', context]);
  for (const field of ['busy', 'cwd', 'profile', 'tiles', 'draft', 'theme']) {
    assert.throws(() => parseProfileButtonContext({...context, [field]: true}), /Invalid button context/);
  }
  assert.throws(() => parseProfileButtonContext({...context, session: 'x'.repeat(257)}), /Invalid button context session/);
  assert.throws(() => parseProfileButtonContext({...context, project: 'a\nb'}), /Invalid button context project/);
});

test('prepared buttons parse native actions and reject unknown kinds', () => {
  const prepared = {
    id: 'plan-1',
    origin: 'imported',
    actions: [
      {kind: 'command', value: 'tab.diff'},
      {kind: 'shell', value: 'echo hi'},
      {kind: 'set', key: 'color.accent', value: '#fff'},
    ],
    shellCwd: '/tmp/work',
  };
  assert.deepEqual(parsePreparedButton(prepared), prepared);
  assert.throws(() => parsePreparedButton({...prepared, actions: [{kind: 'shell', value: 'echo hi', when: 'busy'}]}),
    /Invalid button action/);
  assert.throws(() => parsePreparedButton({...prepared, id: '../plan'}), /Invalid button run ID/);
  assert.throws(() => parsePreparedButton({...prepared, origin: 'other'}), /Invalid prepared button/);
  assert.throws(() => parsePreparedButton({...prepared, actions: [{kind: 'mystery', value: 'x'}]}),
    /Invalid button action/);
  assert.throws(() => parsePreparedButton({...prepared, actions: [{kind: 'command', value: 'x', extra: 1}]}),
    /Invalid button action/);
  assert.throws(() => parsePreparedButton({...prepared, shellCwd: ''}), /Invalid button shell folder/);
  assert.throws(() => parsePreparedButton({...prepared, shellCwd: 'a\0b'}), /Invalid button shell folder/);
  assert.throws(() => parsePreparedButton({...prepared, actions: Array.from({length: 65}, () => ({kind: 'notify', value: 'x'}))}),
    /Invalid prepared button actions/);
  assert.equal(parsePreparedButton({...prepared, shellCwd: null}).shellCwd, null);
});

test('plan requests take only an opaque plan id and an action index', () => {
  assert.deepEqual(profilesRequests.profilesRunButtonShell.parse(['plan-1', 3]), ['plan-1', 3]);
  assert.deepEqual(profilesRequests.profilesConfirmButton.parse(['plan-1']), ['plan-1']);
  assert.deepEqual(profilesRequests.profilesFinishButton.parse(['plan-1']), ['plan-1']);
  assert.throws(() => profilesRequests.profilesConfirmButton.parse(['plan/1']), /Invalid button run ID/);
  for (const index of [-1, 64, 1.5, '1', NaN]) {
    assert.throws(() => profilesRequests.profilesRunButtonShell.parse(['plan-1', index]), /Invalid button action index/);
  }
  for (const plan of ['', 'plan 1', 'plan/1', 'p'.repeat(129), null]) {
    assert.throws(() => profilesRequests.profilesFinishButton.parse([plan]), /Invalid button run ID/);
  }
  assert.throws(() => profilesRequests.profilesRunButtonShell.parse(['plan-1', 0, '/tmp']), /expects 2 arguments/);
  assert.throws(() => profilesRequests.profilesFinishButton.parse(['plan-1', 'run']), /expects 1 arguments/);
});
