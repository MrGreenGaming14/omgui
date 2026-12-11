import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ProfileButton} from '../shared/profiles';
import {createActionSession} from './actionSession';
import {
  analyzeButton, buttonShortcuts, executeMappedActions, mapButtonStep, parseButtonStep, type RendererActionHost,
} from './buttonActions';

function button(id: string, label = id, keys: string | null = null): ProfileButton {
  return {
    id, label, icon: null, tooltip: null, keys, iconOnly: false,
    steps: ['notify: run'], script: null, file: null,
  };
}

function recorder(overrides: Partial<RendererActionHost> = {}) {
  const calls: string[] = [];
  const host: RendererActionHost = {
    beginButtonRun: () => { calls.push('begin'); },
    endButtonRun: () => { calls.push('end'); },
    openTile: tile => { calls.push(`open:${tile}`); },
    closeTile: tile => { calls.push(`close:${tile}`); },
    focusTile: tile => { calls.push(`focus:${tile}`); },
    closeActiveTile: () => { calls.push('closeActive'); },
    maximizeActivePane: () => { calls.push('maximize'); },
    resetLayout: () => { calls.push('reset'); },
    runLayoutCommand: command => { calls.push(`layout:${command}`); },
    newSession: () => { calls.push('newSession'); },
    stepSession: direction => { calls.push(`stepSession:${direction}`); },
    stepProject: direction => { calls.push(`stepProject:${direction}`); },
    focusSidebarSearch: () => { calls.push('sidebarSearch'); },
    toggleSessionPin: async () => { calls.push('pin'); },
    showKeymap: () => { calls.push('keymap'); },
    openPage: page => { calls.push(`page:${page}`); },
    insertDraft: text => { calls.push(`insert:${text}`); },
    sendPrompt: async text => { calls.push(`prompt:${text}`); },
    selectTheme: async id => { calls.push(`theme:${id}`); },
    setThemeOverride: async (key, value) => { calls.push(`override:${key}=${value}`); },
    switchProfile: async slug => { calls.push(`profile:${slug}`); },
    notify: text => { calls.push(`notify:${text}`); },
    copyText: async text => { calls.push(`copy:${text}`); },
    ...overrides,
  };
  return {calls, host};
}

test('steps split like the Rust grammar, including palette command IDs', () => {
  assert.deepEqual(parseButtonStep(' open: files '), {kind: 'open', value: 'files', raw: 'open: files'});
  assert.deepEqual(parseButtonStep('set: color.accent = #fff'), {kind: 'set', key: 'color.accent', value: '#fff', raw: 'set: color.accent = #fff'});
  assert.deepEqual(parseButtonStep('set: broken'), {kind: 'malformedSet', raw: 'set: broken'});
  assert.deepEqual(parseButtonStep('button.other'), {kind: 'nestedButton', raw: 'button.other'});
  assert.deepEqual(parseButtonStep('  '), {kind: 'empty'});
  assert.deepEqual(parseButtonStep('session.new'), {kind: 'command', id: 'session.new', raw: 'session.new'});
});

test('every step maps to the existing renderer control it dispatches', () => {
  const cases: ReadonlyArray<readonly [string, Record<string, unknown>]> = [
    ['open: files', {kind: 'openTile', tile: 'files'}],
    ['open: screen.decisions', {kind: 'openTile', tile: 'decisions'}],
    ['open: bar.review', {kind: 'openTile', tile: 'buttons'}],
    ['close: notes', {kind: 'closeTile', tile: 'notes'}],
    ['focus: chat', {kind: 'focusTile', tile: 'chat'}],
    ['insert: hello', {kind: 'insert', text: 'hello'}],
    ['theme: dark', {kind: 'theme', id: 'dark'}],
    ['profile: work', {kind: 'profile', slug: 'work'}],
    ['set: color.accent=#fff', {kind: 'themeOverride', key: 'color.accent', value: '#fff'}],
    ['notify: done', {kind: 'notify', text: 'done'}],
    ['copy: text', {kind: 'copy', text: 'text'}],
    ['session.new', {kind: 'sessionNew'}],
    ['session.next', {kind: 'sessionStep', direction: 'next'}],
    ['project.tab.previous', {kind: 'projectStep', direction: 'previous'}],
    ['sidebar.search', {kind: 'sidebarSearch'}],
    ['sidebar.pin', {kind: 'toggleSessionPin'}],
    ['keymap.show', {kind: 'showKeymap'}],
    ['panel.toggle', {kind: 'layoutCommand', command: 'sidebar.toggle'}],
    ['tile.close', {kind: 'closeActiveTile'}],
    ['tile.maximize', {kind: 'maximizeActivePane'}],
    ['layout.reset', {kind: 'resetLayout'}],
    ['panel.agents', {kind: 'openTile', tile: 'agents'}],
    ['appearance.open', {kind: 'openTile', tile: 'appearance'}],
    ['profiles.open', {kind: 'openTile', tile: 'profiles'}],
    ['updater.check', {kind: 'openTile', tile: 'screen.updates'}],
    ['models.settings', {kind: 'openPage', page: 'Configs'}],
    ['tab.diff', {kind: 'openTile', tile: 'diff'}],
    ['tab.bar.review', {kind: 'openTile', tile: 'buttons'}],
    ['tile.split.left', {kind: 'layoutCommand', command: 'tile.split.left'}],
  ];
  for (const [step, expected] of cases) {
    const result = mapButtonStep(step);
    assert.ok(result.mappable, step);
    assert.deepEqual(result.action, expected, step);
  }
});

test('steps Electron cannot run stay deferred with a reason', () => {
  const cases: ReadonlyArray<readonly [string, RegExp]> = [
    ['button.other', /Nested/],
    ['shell: echo hi', /script runner/],
    ['prompt:', /empty/],
    ['open: future.view', /does not exist in Electron/],
    ['theme: Dark', /Invalid theme ID/],
    ['profile: Bad', /Invalid profile slug/],
    ['set: bad', /Malformed/],
    ['set: key=', /Invalid theme override/],
    ['palette.toggle', /palette/],
    ['profile.new', /Profiles tile/],
    ['session.interrupt', /composer/],
    ['surfaces.open', /no Electron tile yet/],
    ['mystery.command', /no Electron equivalent/],
  ];
  for (const [step, reason] of cases) {
    const result = mapButtonStep(step);
    assert.equal(result.mappable, false, step);
    assert.match(result.reason, reason, step);
  }
});

test('buttons are judged by their action shape and the imported-profile allow list', () => {
  assert.equal(analyzeButton({steps: [], script: 'print(1)', file: null}).kind, 'script');
  assert.equal(analyzeButton({steps: [], script: null, file: 'a.rhai'}).kind, 'file');
  assert.equal(analyzeButton({steps: [], script: null, file: null}).kind, 'empty');

  const localPrompt = analyzeButton({steps: ['prompt: hello'], script: null, file: null});
  assert.ok(localPrompt.runnable && localPrompt.kind === 'steps');
  assert.equal(localPrompt.needsConfirmation, false);

  const importedPrompt = analyzeButton({steps: ['prompt: hello'], script: null, file: null}, 'imported');
  assert.ok(importedPrompt.runnable && importedPrompt.kind === 'steps');
  assert.equal(importedPrompt.needsConfirmation, true);

  const diff = analyzeButton({steps: ['tab.diff'], script: null, file: null}, 'imported');
  assert.ok(diff.runnable && diff.kind === 'steps');
  assert.equal(diff.needsConfirmation, false);

  const switchProfile = analyzeButton({steps: ['profile: work'], script: null, file: null}, 'imported');
  assert.equal(switchProfile.runnable, false);
  assert.ok(switchProfile.kind === 'steps');
  assert.match(switchProfile.unmappable[0].reason, /not allowed for imported/);

  const mixed = analyzeButton({steps: ['open: files', 'shell: echo hi'], script: null, file: null});
  assert.equal(mixed.runnable, false);
  assert.ok(mixed.kind === 'steps');
  assert.deepEqual(mixed.actions, [{kind: 'openTile', tile: 'files'}]);
});

test('shortcut binding mirrors the keymap: built-ins win, then the first button', () => {
  const first = button('first', 'First', 'alt+f5');
  const duplicate = button('duplicate', 'Duplicate', 'alt+f5');
  const builtin = button('builtin', 'Built-in', 'ctrl+n');
  const invalid = button('invalid', 'Invalid', 'ctrl+');
  const {bindings, notices} = buttonShortcuts([first, duplicate, builtin, invalid], '');

  assert.deepEqual(bindings.map(binding => binding.value.id), ['first']);
  assert.match(notices[0], /`duplicate`: alt\+f5 is already Button: First/);
  assert.match(notices[1], /`builtin`: ctrl\+n is already New session/);
  assert.match(notices[2], /`invalid`: ctrl\+ is not a valid shortcut/);
  assert.deepEqual(buttonShortcuts([button('mac', 'Mac', 'primary+n')], 'darwin').bindings, []);
});

test('mapped actions run in order through the host', async () => {
  const {calls, host} = recorder();
  await executeMappedActions([
    {kind: 'openTile', tile: 'files'},
    {kind: 'insert', text: 'note'},
    {kind: 'prompt', text: 'hello'},
    {kind: 'theme', id: 'dark'},
    {kind: 'themeOverride', key: 'color.accent', value: '#fff'},
    {kind: 'profile', slug: 'work'},
    {kind: 'notify', text: 'done'},
    {kind: 'closeTile', tile: 'notes'},
  ], host);
  assert.deepEqual(calls, [
    'begin', 'open:files', 'insert:note', 'prompt:hello', 'theme:dark', 'override:color.accent=#fff',
    'profile:work', 'notify:done', 'close:notes', 'end',
  ]);
});

test('a run still closes its session bracket when an action fails', async () => {
  const {calls, host} = recorder({sendPrompt: async () => { throw new Error('The button failed.'); }});
  await assert.rejects(executeMappedActions([{kind: 'prompt', text: 'hello'}], host), /The button failed/);
  assert.deepEqual(calls, ['begin', 'end']);
});

test('a run resolves prompts against the destination it navigated to', async () => {
  const session = createActionSession();
  const prompts: Array<string | null> = [];
  let selected: string | null = 'old-session';
  const {host} = recorder({
    beginButtonRun: session.begin,
    endButtonRun: session.end,
    newSession: () => { session.move(null); selected = null; },
    stepSession: () => { session.move('next-session'); selected = 'next-session'; },
    sendPrompt: async () => { prompts.push(session.resolve(selected)); },
  });
  await executeMappedActions([{kind: 'sessionNew'}, {kind: 'prompt', text: 'first'}], host);
  assert.deepEqual(prompts, [null], 'the prompt starts the new session, not the old selection');

  selected = 'old-session';
  await executeMappedActions([{kind: 'sessionStep', direction: 'next'}, {kind: 'prompt', text: 'second'}], host);
  assert.deepEqual(prompts, [null, 'next-session']);
});
