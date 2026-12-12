import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ButtonAction, PreparedButton, ProfileButton} from '../shared/profiles';
import {createActionSession} from './actionSession';
import {
  analyzePreparedButton, buttonEligibility, buttonShortcuts, executeMappedActions, mapButtonAction, mapButtonStep,
  parseButtonStep, type RendererActionHost,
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
    interruptSession: async () => { calls.push('interrupt'); },
    focusComposer: () => { calls.push('focusComposer'); },
    runShell: async index => { calls.push(`shell:${index}`); return `output ${index}`; },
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
    ['session.interrupt', {kind: 'interruptSession'}],
    ['composer.focus', {kind: 'focusComposer'}],
    ['panel.toggle', {kind: 'layoutCommand', command: 'sidebar.toggle'}],
    ['tile.close', {kind: 'closeActiveTile'}],
    ['tile.maximize', {kind: 'maximizeActivePane'}],
    ['layout.reset', {kind: 'resetLayout'}],
    ['panel.agents', {kind: 'openTile', tile: 'agents'}],
    ['appearance.open', {kind: 'openTile', tile: 'appearance'}],
    ['profiles.open', {kind: 'openTile', tile: 'profiles'}],
    ['updater.check', {kind: 'openTile', tile: 'screen.updates'}],
    ['models.settings', {kind: 'openPage', page: 'Configs'}],
    ['sidebar.tools', {kind: 'openPage', page: 'Configs'}],
    ['sidebar.peers', {kind: 'openTile', tile: 'peers'}],
    ['tab.diff', {kind: 'openTile', tile: 'diff'}],
    ['tab.bar.review', {kind: 'openTile', tile: 'buttons'}],
    ['tile.split.left', {kind: 'layoutCommand', command: 'tile.split.left'}],
    ['shell: echo hi', {kind: 'shell', index: 0}],
    ['shell:', {kind: 'noop'}],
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
    ['prompt:', /empty/],
    ['open: future.view', /does not exist in Electron/],
    ['theme: Dark', /Invalid theme ID/],
    ['profile: Bad', /Invalid profile slug/],
    ['set: bad', /Malformed/],
    ['set: key=', /Invalid theme override/],
    ['palette.toggle', /palette/],
    ['profile.new', /Profiles tile/],
    ['sessions.delete', /Sessions tile/],
    ['session.goto.2', /jumps by position/],
    ['surfaces.open', /Surfaces tile/],
    ['peers.refresh', /Peers tile/],
    ['mystery.command', /no Electron equivalent/],
  ];
  for (const [step, reason] of cases) {
    const result = mapButtonStep(step);
    assert.equal(result.mappable, false, step);
    assert.match(result.reason, reason, step);
  }
});

test('native actions map to renderer controls and keep their plan index for shell steps', () => {
  const cases: ReadonlyArray<readonly [ButtonAction, number, Record<string, unknown>]> = [
    [{kind: 'command', value: 'session.new'}, 0, {kind: 'sessionNew'}],
    [{kind: 'command', value: 'session.interrupt'}, 0, {kind: 'interruptSession'}],
    [{kind: 'open', value: 'bar.review'}, 0, {kind: 'openTile', tile: 'buttons'}],
    [{kind: 'close', value: 'notes'}, 0, {kind: 'closeTile', tile: 'notes'}],
    [{kind: 'focus', value: 'chat'}, 0, {kind: 'focusTile', tile: 'chat'}],
    [{kind: 'theme', value: 'dark'}, 0, {kind: 'theme', id: 'dark'}],
    [{kind: 'profile', value: 'work'}, 0, {kind: 'profile', slug: 'work'}],
    [{kind: 'set', key: 'color.accent', value: '#fff'}, 0, {kind: 'themeOverride', key: 'color.accent', value: '#fff'}],
    [{kind: 'prompt', value: 'hello'}, 0, {kind: 'prompt', text: 'hello'}],
    [{kind: 'prompt', value: '  '}, 0, {kind: 'noop'}],
    [{kind: 'insert', value: 'note'}, 0, {kind: 'insert', text: 'note'}],
    [{kind: 'notify', value: 'done'}, 0, {kind: 'notify', text: 'done'}],
    [{kind: 'copy', value: 'text'}, 0, {kind: 'copy', text: 'text'}],
    [{kind: 'shell', value: 'echo hi'}, 4, {kind: 'shell', index: 4}],
    [{kind: 'shell', value: ' '}, 0, {kind: 'noop'}],
  ];
  for (const [action, index, expected] of cases) {
    const result = mapButtonAction(action, index);
    assert.ok(result.mappable, JSON.stringify(action));
    assert.deepEqual(result.action, expected, JSON.stringify(action));
  }
  assert.equal(mapButtonAction({kind: 'open', value: 'future.view'}).mappable, false);
});

test('a prepared button is preflighted before any action runs', () => {
  const prepared = (change: Partial<PreparedButton>): PreparedButton => ({
    id: 'plan-1', origin: 'local', actions: [], shellCwd: null, ...change,
  });
  const localShell = analyzePreparedButton(prepared({
    actions: [{kind: 'shell', value: 'echo hi'}, {kind: 'notify', value: 'done'}],
    shellCwd: '/tmp/work',
  }));
  if (!localShell.runnable) assert.fail('a shell plan with a folder must run');
  assert.deepEqual(localShell.actions, [{kind: 'shell', index: 0}, {kind: 'notify', text: 'done'}]);
  assert.equal(localShell.needsConfirmation, true);

  const localEffects = analyzePreparedButton(prepared({actions: [{kind: 'notify', value: 'done'}]}));
  if (!localEffects.runnable) assert.fail('a local notice must run');
  assert.equal(localEffects.needsConfirmation, false);

  const importedEffects = analyzePreparedButton(prepared({
    origin: 'imported', actions: [{kind: 'notify', value: 'done'}],
  }));
  if (!importedEffects.runnable) assert.fail('an imported notice must run');
  assert.equal(importedEffects.needsConfirmation, true);

  const importedCommand = analyzePreparedButton(prepared({
    origin: 'imported', actions: [{kind: 'command', value: 'session.new'}],
  }));
  if (importedCommand.runnable) assert.fail('an imported session command must be refused');
  assert.match(importedCommand.reason, /not allowed for imported/);

  const importedDiff = analyzePreparedButton(prepared({
    origin: 'imported', actions: [{kind: 'command', value: 'tab.diff'}],
  }));
  assert.equal(importedDiff.runnable, true);

  const unsupported = analyzePreparedButton(prepared({actions: [{kind: 'command', value: 'tools.hosts'}]}));
  if (unsupported.runnable) assert.fail('an unsupported command must be refused');
  assert.match(unsupported.reason, /Tools & MCP/);

  const noFolder = analyzePreparedButton(prepared({
    actions: [{kind: 'shell', value: 'echo hi'}], shellCwd: null,
  }));
  if (noFolder.runnable) assert.fail('a shell action needs a trusted folder');
  assert.match(noFolder.reason, /safe shell folder/);

  const invalidOverride = analyzePreparedButton(prepared({actions: [{kind: 'set', key: 'bad', value: 'x'}]}));
  if (invalidOverride.runnable) assert.fail('an invalid override must be refused');
  assert.match(invalidOverride.reason, /Invalid theme override/);
});

test('button eligibility reports known controls and native-checked Rhai', () => {
  assert.equal(buttonEligibility({steps: [], script: 'print(1)', file: null}).checkedOnRun, true);
  assert.equal(buttonEligibility({steps: [], script: 'print(1)', file: null}).runnable, true);
  assert.equal(buttonEligibility({steps: [], script: null, file: 'a.rhai'}).checkedOnRun, true);
  assert.equal(buttonEligibility({steps: [], script: null, file: null}).runnable, false);

  const shell = buttonEligibility({steps: ['shell: echo hi'], script: null, file: null});
  assert.equal(shell.runnable, true);
  assert.match(shell.summary, /shell steps ask before running/);

  const imported = buttonEligibility({steps: ['profile: work'], script: null, file: null}, 'imported');
  assert.equal(imported.runnable, false);
  assert.match(imported.summary, /some steps cannot run here/);
  assert.match(imported.reasons[0], /not allowed for imported/);

  const blocked = buttonEligibility({steps: ['open: future.view'], script: null, file: null});
  assert.equal(blocked.runnable, false);
  assert.match(blocked.reasons[0], /does not exist in Electron/);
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
    {kind: 'interruptSession'},
    {kind: 'focusComposer'},
    {kind: 'shell', index: 2},
    {kind: 'notify', text: 'done'},
    {kind: 'closeTile', tile: 'notes'},
  ], host);
  assert.deepEqual(calls, [
    'begin', 'open:files', 'insert:note', 'prompt:hello', 'theme:dark', 'override:color.accent=#fff',
    'profile:work', 'interrupt', 'focusComposer', 'shell:2', 'notify:output 2', 'notify:done', 'close:notes', 'end',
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
