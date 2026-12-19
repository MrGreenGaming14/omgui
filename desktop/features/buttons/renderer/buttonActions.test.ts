import assert from 'node:assert/strict';
import {test} from 'node:test';
import {type ButtonAction, type PreparedButton, type ProfileButton} from '../../profiles/shared/api';
import {createActionSession} from './actionSession';
import {buttonCommand, buttonExtension} from './extension';
import {
  analyzePreparedButton, buttonEligibility, buttonShortcuts, executeMappedActions, mapButtonStep,
  type RendererActionHost,
} from './buttonActions';

function button(id: string, label = id, keys: string | null = null): ProfileButton {
  return {
    id, label, icon: null, tooltip: null, keys, iconOnly: false,
    actions: [{kind: 'notify', value: 'run'}], legacy: null,
  };
}

test('profile commands retain guarded JSON actions and cannot run legacy or removed buttons', async () => {
  const item = button('1-check', 'Check', 'primary+k');
  item.actions.push({kind: 'shell', value: 'pwd'});
  const legacy = {...button('old'), legacy: 'old.rhai'};
  const profile = {slug: 'work', origin: 'imported' as const, buttons: [item, legacy]};
  const before = structuredClone(profile);
  const extension = buttonExtension(profile);
  assert.equal(extension.manifest.trust, 'imported');
  assert.ok(extension.manifest.permissions.includes('exec.gated'));
  const name = extension.manifest.contributes.commands![0].name;
  assert.equal(extension.manifest.contributes.gatedActions![0].action, name);
  const plan = await extension.dispatch(name, async (slug, id) => {
    assert.equal(slug, 'work');
    return profile.buttons.find(button => button.id === id)!.actions;
  });
  assert.deepEqual(plan, before.buttons[0].actions);
  assert.deepEqual(profile, before);
  const unavailable = () => assert.fail('Unavailable command reached the plan broker');
  assert.throws(() => extension.dispatch(buttonCommand('old'), unavailable), /Unavailable/);
  assert.throws(() => buttonExtension({...profile, buttons: []}).dispatch(name, unavailable), /Unavailable/);
});
function recorder(overrides: Partial<RendererActionHost> = {}) {
  const calls: string[] = [];
  const host: RendererActionHost = {
    openTile: tile => { calls.push(`open:${tile}`); },
    closeTile: tile => { calls.push(`close:${tile}`); },
    focusTile: tile => { calls.push(`focus:${tile}`); },
    closeActiveTile: () => { calls.push('closeActive'); },
    maximizeActivePane: () => { calls.push('maximize'); },
    resetLayout: () => { calls.push('reset'); },
    runLayoutCommand: command => { calls.push(`layout:${command}`); },
    navigate: command => { calls.push(command); },
    focusSidebarSearch: () => { calls.push('sidebarSearch'); },
    toggleSessionPin: async () => { calls.push('pin'); return true; },
    showKeymap: () => { calls.push('keymap'); },
    openPage: page => { calls.push(`page:${page}`); },
    insertDraft: text => { calls.push(`insert:${text}`); },
    sendPrompt: async text => { calls.push(`prompt:${text}`); return true; },
    selectTheme: async id => { calls.push(`theme:${id}`); },
    setThemeOverride: async (key, value) => { calls.push(`override:${key}=${value}`); },
    switchProfile: async slug => { calls.push(`profile:${slug}`); },
    notify: text => { calls.push(`notify:${text}`); },
    copyText: async text => { calls.push(`copy:${text}`); },
    interruptSession: async () => { calls.push('interrupt'); return true; },
    focusComposer: () => { calls.push('focusComposer'); },
    runShell: async index => { calls.push(`shell:${index}`); return `output ${index}`; },
    ...overrides,
  };
  return {calls, host};
}

function bind(step: ButtonAction, index = 0) {
  const result = mapButtonStep(step, index, 'local');
  if ('reason' in result) assert.fail(result.reason);
  return result.run;
}

test('an imported command is rejected before any local side effect', () => {
  const analysis = analyzePreparedButton({
    id: 'plan-1', origin: 'imported', shellCwd: null,
    actions: [{kind: 'notify', value: 'first'}, {kind: 'command', value: 'session.new'}],
  });
  if (analysis.runnable) assert.fail('an imported command needs to pass the host policy');
  assert.match(analysis.reason, /not allowed for imported/);
});

test('every step maps to the existing renderer control it dispatches', async () => {
  const cases: [ButtonAction, string[]][] = [
    [{kind: 'open', value: 'files'}, ['open:files']],
    [{kind: 'open', value: 'screen.decisions'}, ['open:decisions']],
    [{kind: 'open', value: 'bar.review'}, ['open:buttons']],
    [{kind: 'close', value: 'notes'}, ['close:notes']],
    [{kind: 'focus', value: 'chat'}, ['focus:chat']],
    [{kind: 'insert', value: 'hello'}, ['insert:hello']],
    [{kind: 'theme', value: 'dark'}, ['theme:dark']],
    [{kind: 'profile', value: 'work'}, ['profile:work']],
    [{kind: 'set', key: 'color.accent', value: '#fff'}, ['override:color.accent=#fff']],
    [{kind: 'notify', value: 'done'}, ['notify:done']],
    [{kind: 'copy', value: 'text'}, ['copy:text']],
    [{kind: 'command', value: 'session.new'}, ['session.new']],
    [{kind: 'command', value: 'session.next'}, ['session.next']],
    [{kind: 'command', value: 'project.tab.previous'}, ['project.previous']],
    [{kind: 'command', value: 'sidebar.search'}, ['sidebarSearch']],
    [{kind: 'command', value: 'sidebar.pin'}, ['pin']],
    [{kind: 'command', value: 'keymap.show'}, ['keymap']],
    [{kind: 'command', value: 'session.interrupt'}, ['interrupt']],
    [{kind: 'command', value: 'composer.focus'}, ['focusComposer']],
    [{kind: 'command', value: 'panel.toggle'}, ['layout:sidebar.toggle']],
    [{kind: 'command', value: 'tile.close'}, ['closeActive']],
    [{kind: 'command', value: 'tile.maximize'}, ['maximize']],
    [{kind: 'command', value: 'layout.reset'}, ['reset']],
    [{kind: 'command', value: 'panel.agents'}, ['open:agents']],
    [{kind: 'command', value: 'appearance.open'}, ['open:appearance']],
    [{kind: 'command', value: 'profiles.open'}, ['open:profiles']],
    [{kind: 'command', value: 'updater.check'}, ['open:screen.updates']],
    [{kind: 'command', value: 'models.settings'}, ['page:Configs']],
    [{kind: 'command', value: 'sidebar.tools'}, ['page:Configs']],
    [{kind: 'command', value: 'sidebar.peers'}, ['open:peers']],
    [{kind: 'command', value: 'tab.diff'}, ['open:diff']],
    [{kind: 'command', value: 'tab.bar.review'}, ['open:buttons']],
    [{kind: 'command', value: 'tile.split.left'}, ['layout:tile.split.left']],
    [{kind: 'shell', value: 'echo hi'}, ['shell:0', 'notify:output 0']],
    [{kind: 'shell', value: ''}, []],
  ];
  for (const [step, expected] of cases) {
    const {host, calls} = recorder();
    await bind(step)(host);
    assert.deepEqual(calls, expected, JSON.stringify(step));
  }
});

test('steps Electron cannot run stay deferred with a reason', () => {
  const cases: ReadonlyArray<readonly [ButtonAction, RegExp]> = [
    [{kind: 'open', value: 'future.view'}, /does not exist in Electron/],
    [{kind: 'theme', value: 'Dark'}, /Invalid theme ID/],
    [{kind: 'profile', value: 'Bad'}, /Invalid profile slug/],
    [{kind: 'set', key: 'key', value: ''}, /Invalid theme override/],
    [{kind: 'command', value: 'palette.toggle'}, /palette/],
    [{kind: 'command', value: 'profile.new'}, /Profiles tile/],
    [{kind: 'command', value: 'sessions.delete'}, /Sessions tile/],
    [{kind: 'command', value: 'session.goto.2'}, /jumps by position/],
    [{kind: 'command', value: 'surfaces.open'}, /Surfaces tile/],
    [{kind: 'command', value: 'peers.refresh'}, /Peers tile/],
    [{kind: 'command', value: 'mystery.command'}, /no Electron equivalent/],
  ];
  for (const [step, reason] of cases) {
    const result = mapButtonStep(step, 0, 'local');
    assert.ok('reason' in result, JSON.stringify(step));
    assert.match(result.reason, reason, JSON.stringify(step));
  }
});

test('native actions map to renderer controls and keep their plan index for shell steps', async () => {
  const cases: [ButtonAction, number, string[]][] = [
    [{kind: 'command', value: 'session.new'}, 0, ['session.new']],
    [{kind: 'command', value: 'session.interrupt'}, 0, ['interrupt']],
    [{kind: 'open', value: 'bar.review'}, 0, ['open:buttons']],
    [{kind: 'close', value: 'notes'}, 0, ['close:notes']],
    [{kind: 'focus', value: 'chat'}, 0, ['focus:chat']],
    [{kind: 'theme', value: 'dark'}, 0, ['theme:dark']],
    [{kind: 'profile', value: 'work'}, 0, ['profile:work']],
    [{kind: 'set', key: 'color.accent', value: '#fff'}, 0, ['override:color.accent=#fff']],
    [{kind: 'prompt', value: 'hello'}, 0, ['prompt:hello']],
    [{kind: 'prompt', value: '  '}, 0, []],
    [{kind: 'insert', value: 'note'}, 0, ['insert:note']],
    [{kind: 'notify', value: 'done'}, 0, ['notify:done']],
    [{kind: 'copy', value: 'text'}, 0, ['copy:text']],
    [{kind: 'shell', value: 'echo hi'}, 4, ['shell:4', 'notify:output 4']],
    [{kind: 'shell', value: ' '}, 0, []],
  ];
  for (const [action, index, expected] of cases) {
    const {host, calls} = recorder();
    await bind(action, index)(host);
    assert.deepEqual(calls, expected, JSON.stringify(action));
  }
  assert.ok('reason' in mapButtonStep({kind: 'open', value: 'future.view'}, 0, 'local'));
});

test('a prepared button is preflighted before any action runs', async () => {
  const prepared = (change: Partial<PreparedButton>): PreparedButton => ({
    id: 'plan-1', origin: 'local', actions: [], shellCwd: null, ...change,
  });
  const localShell = analyzePreparedButton(prepared({
    actions: [{kind: 'shell', value: 'echo hi'}, {kind: 'notify', value: 'done'}],
    shellCwd: '/tmp/work',
  }));
  if (!localShell.runnable) assert.fail('a shell plan with a folder must run');
  const {calls, host} = recorder();
  await executeMappedActions(localShell.actions, host);
  assert.deepEqual(calls, ['shell:0', 'notify:output 0', 'notify:done']);
  assert.equal(localShell.needsConfirmation, true);

  const localEffects = analyzePreparedButton(prepared({actions: [{kind: 'notify', value: 'done'}]}));
  if (!localEffects.runnable) assert.fail('a local notice must run');
  assert.equal(localEffects.needsConfirmation, false);

  const importedEffects = analyzePreparedButton(prepared({
    origin: 'imported', actions: [{kind: 'notify', value: 'done'}],
  }));
  if (!importedEffects.runnable) assert.fail('an imported notice must run');
  assert.equal(importedEffects.needsConfirmation, true);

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

test('legacy buttons are disabled and only unconditional failures block planning', () => {
  const legacy = {...button('old', 'Old', 'alt+f5'), actions: [], legacy: 'print(1)'};
  assert.equal(buttonEligibility(legacy).runnable, false);
  assert.deepEqual(buttonShortcuts([legacy]).bindings, []);
  const shell = buttonEligibility({actions: [{kind: 'shell', value: 'echo hi'}], legacy: null});
  assert.equal(shell.runnable, true);
  assert.match(shell.summary, /shell actions ask before running/);
  const imported = buttonEligibility({actions: [{kind: 'profile', value: 'work'}], legacy: null}, 'imported');
  assert.equal(imported.runnable, false);
  assert.match(imported.summary, /some actions cannot run here/);
  assert.match(imported.reasons[0], /not allowed for imported/);
  const blocked = buttonEligibility({actions: [{kind: 'open', value: 'future.view'}], legacy: null});
  assert.equal(blocked.runnable, false);
  assert.match(blocked.reasons[0], /does not exist in Electron/);
  const guarded = buttonEligibility({actions: [{kind: 'open', value: 'future.view', when: 'busy'}], legacy: null});
  assert.equal(guarded.runnable, true);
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
    bind({kind: 'open', value: 'files'}),
    bind({kind: 'insert', value: 'note'}),
    bind({kind: 'prompt', value: 'hello'}),
    bind({kind: 'theme', value: 'dark'}),
    bind({kind: 'set', key: 'color.accent', value: '#fff'}),
    bind({kind: 'profile', value: 'work'}),
    bind({kind: 'command', value: 'session.interrupt'}),
    bind({kind: 'command', value: 'composer.focus'}),
    bind({kind: 'shell', value: 'echo hi'}, 2),
    bind({kind: 'notify', value: 'done'}),
    bind({kind: 'close', value: 'notes'}),
  ], host);
  assert.deepEqual(calls, [
    'open:files', 'insert:note', 'prompt:hello', 'theme:dark', 'override:color.accent=#fff',
    'profile:work', 'interrupt', 'focusComposer', 'shell:2', 'notify:output 2', 'notify:done', 'close:notes',
  ]);
});

test('approval and async effects stay ordered across empty steps', async () => {
  const plan = analyzePreparedButton({
    id: 'plan-1', origin: 'local', shellCwd: '/tmp/work',
    actions: [
      {kind: 'shell', value: ' '},
      {kind: 'prompt', value: ''},
      {kind: 'shell', value: 'echo hi'},
      {kind: 'insert', value: 'after'},
    ],
  });
  assert.ok(plan.runnable && plan.needsConfirmation);
  const {host, calls} = recorder({runShell: index => {
    calls.push(`approve:${index}`);
    return Promise.resolve('approved');
  }});
  const run = executeMappedActions(plan.actions, host);
  assert.deepEqual(calls, ['approve:2']);
  await run;
  assert.deepEqual(calls, ['approve:2', 'notify:approved', 'insert:after']);
});

test('a thrown effect stops the run and a subsequent run can proceed', async () => {
  const {calls, host} = recorder({sendPrompt: async () => { throw new Error('The button failed.'); }});
  await assert.rejects(executeMappedActions([bind({kind: 'prompt', value: 'hello'}), bind({kind: 'copy', value: 'stale'})], host), /The button failed/);
  await executeMappedActions([bind({kind: 'copy', value: 'fresh'})], host);
  assert.deepEqual(calls, ['copy:fresh']);
});

test('reporting a failed session operation locally does not authorize a following effect', async () => {
  for (const step of [{kind: 'command', value: 'sidebar.pin'}, {kind: 'command', value: 'session.interrupt'}, {kind: 'prompt', value: 'hello'}] as const) {
    const failure = async () => 'not confirmed';
    const {calls, host} = recorder({toggleSessionPin: failure, interruptSession: failure, sendPrompt: failure});
    await assert.rejects(executeMappedActions([bind(step), bind({kind: 'shell', value: 'echo hi'}), bind({kind: 'copy', value: 'stale'})], host), /not confirmed/);
    assert.deepEqual(calls, []);
  }
});

test('a run resolves prompts against the destination it navigated to', async () => {
  const prompts: Array<string | null> = [];
  const {host} = recorder();
  function runHost() {
    const session = createActionSession('old-session');
    return {
      ...host,
      navigate(command: string) { session.move(command === 'session.new' ? null : 'next-session'); },
      async sendPrompt() { prompts.push(session.resolve()); return true as const; },
    };
  }
  await executeMappedActions([bind({kind: 'command', value: 'session.new'}), bind({kind: 'prompt', value: 'first'})], runHost());
  assert.deepEqual(prompts, [null], 'the prompt starts the new session, not the old selection');

  await executeMappedActions([bind({kind: 'command', value: 'session.next'}), bind({kind: 'prompt', value: 'second'})], runHost());
  assert.deepEqual(prompts, [null, 'next-session']);
});
