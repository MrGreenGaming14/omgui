import assert from 'node:assert/strict';
import {test} from 'node:test';
import {
  isValidControlId, isValidProfileSlug, parsePreparedButton, parseProfileCreateResult,
  parseProfileLayout, parseProfilesSnapshot, profilesRequests, type ProfileButton, type ProfileLayout,
  type ProfilesSnapshot,
} from './profiles';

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
  steps: ['open: files'], script: null, file: null,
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

test('profile snapshots round-trip and every control id must be a lowercase slug', () => {
  assert.deepEqual(parseProfilesSnapshot(snapshot), snapshot);
  assert.equal(isValidControlId('button-1'), true);
  assert.equal(isValidControlId('Button'), false);
  assert.equal(isValidControlId(''), false);
  assert.equal(isValidProfileSlug('work'), true);
  for (const reserved of ['con', 'nul', 'com1', 'lpt9']) assert.equal(isValidProfileSlug(reserved), false, reserved);
  assert.throws(() => parseProfilesSnapshot({...snapshot, activeSlug: 'Work'}), /Invalid profile slug/);
  assert.throws(() => profilesRequests.profilesExport.parse(['../work']), /Invalid profile slug/);
  assert.throws(() => parseProfilesSnapshot({...snapshot, extra: true}), /Invalid profiles snapshot/);
});

test('stored labels pass through, while a new button label must be single-line text', () => {
  const stored = {...snapshot, active: {...snapshot.active!, buttons: [{...button, label: 'Line one\nLine two'}]}};
  assert.equal(parseProfilesSnapshot(stored).active?.buttons[0].label, 'Line one\nLine two');

  const edited = {
    previousId: null, button: {...button, label: 'Line one\nLine two'}, bars: [] as string[],
  };
  assert.throws(() => profilesRequests.profilesSaveButton.parse([edited]), /Invalid profile name/);
});

test('a button edit needs exactly one action and all size limits hold', () => {
  const save = (change: Partial<ProfileButton>) =>
    profilesRequests.profilesSaveButton.parse([{previousId: null, button: {...button, ...change}, bars: []}]);
  assert.throws(() => save({steps: [], script: null, file: null}), /exactly one/);
  assert.throws(() => save({steps: ['open: files'], script: 'print("hi")'}), /exactly one/);
  assert.throws(() => save({steps: Array.from({length: 65}, () => 'open: files')}), /Invalid button steps/);
  assert.throws(() => save({id: 'Run'}), /Invalid button ID/);
  assert.throws(() => save({steps: ['  ']}), /must not be empty/);
  assert.throws(() => profilesRequests.profilesDeleteButton.parse(['Run']), /Invalid button ID/);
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
  assert.throws(() => profilesRequests.profilesSnapshot.parse([1]), /expects 0 arguments/);
  assert.throws(() => profilesRequests.profilesSwitch.parse(['con']), /Invalid profile slug/);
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
  assert.deepEqual(parseProfileCreateResult({createdSlug: 'new-profile', snapshot}), {createdSlug: 'new-profile', snapshot});
  assert.throws(() => parseProfileCreateResult({createdSlug: 'Work', snapshot}), /Invalid profile slug/);
  assert.throws(() => parseProfileCreateResult({createdSlug: 'new-profile', snapshot: {...snapshot, notices: [1]}}),
    /Invalid profile notices/);
});

test('button preparation accepts only a bounded, exact context', () => {
  const context = {
    session: 'local-session', busy: false, project: 'Work', cwd: '', profile: 'work',
    theme: 'dark', tiles: ['chat', 'files'], draft: 'hello',
  };
  const {parse} = profilesRequests.profilesPrepareButton;
  assert.throws(() => parse(['Work', 'run', context]), /Invalid profile slug/);
  for (const [change, error] of [
    [{extra: true}, /Invalid button context/], [{busy: 'no'}, /Invalid button context/],
    [{profile: 'Work'}, /Invalid profile slug/], [{cwd: 'line\nfolder'}, /Invalid button context folder/],
    [{tiles: Array(65).fill('chat')}, /Invalid button context tiles/], [{draft: '\uD800'}, /Invalid button context draft/],
  ] as const) {
    assert.throws(() => parse(['work', 'run', {...context, ...change}]), error);
  }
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
  assert.throws(() => profilesRequests.profilesConfirmButton.parse(['plan/1']), /Invalid button run ID/);
  assert.throws(() => profilesRequests.profilesRunButtonShell.parse(['plan/1', 3]), /Invalid button run ID/);
  for (const index of [-1, 64, 1.5, '1', NaN]) {
    assert.throws(() => profilesRequests.profilesRunButtonShell.parse(['plan-1', index]), /Invalid button action index/);
  }
  for (const plan of ['', 'plan 1', 'plan/1', 'p'.repeat(129), null]) {
    assert.throws(() => profilesRequests.profilesFinishButton.parse([plan]), /Invalid button run ID/);
  }
  assert.throws(() => profilesRequests.profilesRunButtonShell.parse(['plan-1', 0, '/tmp']), /expects 2 arguments/);
  assert.throws(() => profilesRequests.profilesFinishButton.parse(['plan-1', 'run']), /expects 1 arguments/);
  assert.throws(() => profilesRequests.profilesConfirmButton.parse(['plan-1', 'run']), /expects 1 arguments/);
});
