import assert from 'node:assert/strict';
import {EventEmitter} from 'node:events';
import {mock, test} from 'node:test';
import type {BrowserWindow, MessageBoxOptions, MessageBoxReturnValue} from 'electron';
import type {Request} from '../shared/request';
import type {ProfileButton} from '../shared/profiles';
import {registerProfiles, shownShellCommand, type ButtonPlanOptions, type ProfileDialogs, type ProfilesNative} from './profiles';

type Handler = (window: BrowserWindow, ...args: unknown[]) => Promise<unknown>;

const button: ProfileButton = {
  id: 'run', label: 'Run', icon: null, tooltip: null, keys: null, iconOnly: false,
  steps: ['open: files'], script: null, file: null,
};

const snapshot = {
  activeSlug: 'work',
  profiles: [{slug: 'work', name: 'Work', isActive: true}],
  active: null,
  activeError: null,
  notices: [],
};

function windowFixture(id: number) {
  const state = {destroyed: false};
  const frame = {url: 'file:///desktop/dist/renderer/index.html'};
  const isDestroyed = () => state.destroyed;
  const web = Object.assign(new EventEmitter(), {id, isDestroyed, mainFrame: frame});
  const win = Object.assign(new EventEmitter(), {isDestroyed, webContents: web});
  return {window: win as unknown as BrowserWindow, win, web, frame, state};
}

function setup(
  native: Partial<ProfilesNative>,
  dialogs: Partial<ProfileDialogs> = {},
  openPath = async (_folder: string) => '',
  plans: ButtonPlanOptions = {},
) {
  const handlers = new Map<string, Handler>();
  const complete: ProfilesNative = {
    profilesSnapshot: async () => JSON.stringify(snapshot),
    profilesSwitch: async () => JSON.stringify(snapshot),
    profilesCreate: async () => JSON.stringify({createdSlug: 'work', snapshot}),
    profilesRename: async () => JSON.stringify(snapshot),
    profilesDelete: async () => JSON.stringify(snapshot),
    profilesSaveLayout: async () => JSON.stringify(snapshot),
    profilesExport: async () => JSON.stringify({path: '/tmp/work.omgui-profile', warnings: []}),
    profilesImport: async () => JSON.stringify({slug: 'work', warnings: [], snapshot}),
    profilesActiveFolder: async () => '/data/profiles/work',
    profilesSaveButton: async () => JSON.stringify(snapshot),
    profilesDeleteButton: async () => JSON.stringify(snapshot),
    profilesSaveBar: async () => JSON.stringify(snapshot),
    profilesPrepareButton: async () => JSON.stringify({
      id: 'plan-1', origin: 'local', actions: [{kind: 'notify', value: 'done'}], shellCwd: null,
    }),
    profilesRunButtonShell: async () => null,
    profilesFinishButton: async () => {},
    ...native,
  };
  const profiles = registerProfiles(<Args extends unknown[]>(request: Request<Args>, run: (window: BrowserWindow, ...args: Args) => Promise<unknown>) => {
    handlers.set(request.channel, async (sender, ...args) => run(sender, ...request.parse(args)));
  }, complete, '/data', openPath, {
    showSaveDialog: async () => ({canceled: true, filePath: ''}),
    showOpenDialog: async () => ({canceled: true, filePaths: []}),
    showMessageBox: async () => ({response: 0, checkboxChecked: false}),
    ...dialogs,
  }, () => false, plans);
  const owner = windowFixture(1);
  const callFrom = (sender: BrowserWindow, channel: string, ...args: unknown[]) =>
    handlers.get(`omgui:${channel}`)!(sender, ...args);
  const call = (channel: string, ...args: unknown[]) => callFrom(owner.window, channel, ...args);
  return {call, callFrom, owner, profiles};
}

test('profile edits pass validated JSON to the native module and return a parsed snapshot', async () => {
  const edited = {...snapshot, notices: ['bar placement changed']};
  const profilesSaveButton = mock.fn(async (_dir: string, _json: string) => JSON.stringify(edited));
  const {call} = setup({profilesSaveButton});
  const edit = {previousId: 'old', button, bars: []};
  assert.deepEqual(await call('profilesSaveButton', edit), edited);
  const [dir, json] = profilesSaveButton.mock.calls[0].arguments;
  assert.equal(dir, '/data');
  assert.deepEqual(JSON.parse(json), edit);
});

test('the active folder opens only after the native module resolves it', async () => {
  const profilesActiveFolder = mock.fn(async (_dir: string) => '/data/profiles/work');
  const open = mock.fn(async (_folder: string) => '');
  const {call} = setup({profilesActiveFolder}, {}, open);
  await call('profilesOpenFolder');
  assert.deepEqual(profilesActiveFolder.mock.calls[0].arguments, ['/data']);
  assert.deepEqual(open.mock.calls[0].arguments, ['/data/profiles/work']);

  const failing = setup({}, {}, async () => 'no file manager');
  await assert.rejects(failing.call('profilesOpenFolder'), /Could not open the profile folder: no file manager/);
});

test('profile archives use the dialog choice and stop on cancellation or window close', async () => {
  const path = '/tmp/selected.omgui-profile';
  const profilesExport = mock.fn(async (_dir: string, _slug: string, _path: string) =>
    JSON.stringify({path, warnings: ['review this']}));
  const profilesImport = async () => assert.fail('import without a live approved dialog');
  let canceled = false;
  let close: (() => void) | undefined;
  const select = mock.fn(() => {
    close?.();
    return canceled;
  });
  const {callFrom} = setup({profilesExport, profilesImport}, {
    showSaveDialog: async () => ({canceled: select(), filePath: path}),
    showOpenDialog: async () => ({canceled: select(), filePaths: [path]}),
  });

  const {window} = windowFixture(1);
  assert.deepEqual(await callFrom(window, 'profilesExport', 'work'), {path, warnings: ['review this']});
  for (const [request, ...args] of [['profilesExport', 'work'], ['profilesImport']]) {
    const sender = windowFixture(2);
    canceled = true;
    assert.equal(await callFrom(sender.window, request, ...args), null, `${request} canceled`);
    canceled = false;
    close = () => { sender.state.destroyed = true; };
    assert.equal(await callFrom(sender.window, request, ...args), null, `${request} owner closed`);
    assert.equal(sender.state.destroyed, true, `${request} reached its dialog`);
    close = undefined;
  }
  assert.equal(select.mock.callCount(), 5);
  assert.deepEqual(profilesExport.mock.calls.map(entry => entry.arguments), [['/data', 'work', path]]);
});

const context = {
  session: 'local-session',
  busy: false,
  project: 'Work',
  cwd: '',
  profile: 'work',
  theme: 'dark',
  tiles: ['chat', 'files'],
  draft: 'hello',
};

function prepared(actions: unknown[], shellCwd: string | null = null, origin = 'local') {
  return JSON.stringify({id: 'plan-1', origin, actions, shellCwd});
}

const prepareArgs = ['profilesPrepareButton', 'work', 'run', context] as const;
const shellArgs = ['profilesRunButtonShell', 'plan-1', 0] as const;
const finishArgs = ['profilesFinishButton', 'plan-1'] as const;
const approved = {response: 0, checkboxChecked: false};
const shell = {kind: 'shell', value: 'echo hi'};

function deferred<T>() {
  // The desktop TypeScript lib targets ES2022.
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(finish => { resolve = finish; });
  return {promise, resolve};
}

function shellFixture(dialogs: Partial<ProfileDialogs> = {}, options: ButtonPlanOptions = {}) {
  const run = mock.fn(async (_dir: string, _id: string, _step: number) => 'hi');
  const finish = mock.fn(async (_dir: string, _id: string) => {});
  return {...setup({
    profilesPrepareButton: async () => prepared([shell], '/tmp/work'),
    profilesRunButtonShell: run,
    profilesFinishButton: finish,
  }, dialogs, async () => '', options), run, finish};
}

test('a mixed plan approves each retained shell index once', async () => {
  const actions = [{kind: 'shell', value: 'echo one'}, {kind: 'notify', value: 'middle'}, {kind: 'shell', value: 'echo two'}];
  const compile = mock.fn(async (_dir: string, _slug: string, _id: string, _context: string) => prepared(actions, '/tmp/work'));
  const run = mock.fn(async (_dir: string, _id: string, index: number) => `ran ${index}`);
  const showMessageBox = mock.fn(async (_window: BrowserWindow, _options: MessageBoxOptions) => approved);
  const {call} = setup({profilesPrepareButton: compile, profilesRunButtonShell: run}, {showMessageBox});

  assert.deepEqual(await call(...prepareArgs), {id: 'plan-1', origin: 'local', actions, shellCwd: '/tmp/work'});
  const [dir, slug, id, json] = compile.mock.calls[0].arguments;
  assert.deepEqual([dir, slug, id, JSON.parse(json)], ['/data', 'work', 'run', context]);
  assert.equal(await call(...shellArgs), 'ran 0');
  await assert.rejects(call(...shellArgs), /already ran/);
  await assert.rejects(call('profilesRunButtonShell', 'plan-1', 1), /not a shell command/);
  assert.equal(await call('profilesRunButtonShell', 'plan-1', 2), 'ran 2');

  assert.equal(showMessageBox.mock.callCount(), 2);
  for (const [i, command] of ['echo one', 'echo two'].entries()) {
    const {buttons, defaultId, cancelId, detail} = showMessageBox.mock.calls[i].arguments[1];
    assert.deepEqual([buttons, defaultId, cancelId], [['Run once', 'Cancel'], 1, 1]);
    assert.ok(detail?.includes(command), command);
    assert.match(detail ?? '', /\/tmp\/work/);
  }
  assert.deepEqual(run.mock.calls.map(entry => entry.arguments), [['/data', 'plan-1', 0], ['/data', 'plan-1', 2]]);
});

test('only the owning window can use or finish a plan', async () => {
  const {call, callFrom, run, finish} = shellFixture();
  const other = windowFixture(2).window;
  await call(...prepareArgs);
  await assert.rejects(callFrom(other, ...shellArgs), /Unknown button run/);
  await callFrom(other, ...finishArgs);
  assert.equal(run.mock.callCount(), 0);
  assert.equal(finish.mock.callCount(), 0);
  assert.equal(await call(...shellArgs), 'hi');
  await call(...finishArgs);
  await assert.rejects(call(...shellArgs), /Unknown button run/);
  assert.equal(run.mock.callCount(), 1);
  assert.deepEqual(finish.mock.calls.map(entry => entry.arguments), [['/data', 'plan-1']]);
});

test('preparing a shell plan without a trusted folder releases it', async () => {
  const finish = mock.fn(async (_dir: string, _id: string) => {});
  const {call} = setup({profilesPrepareButton: async () => prepared([shell]), profilesFinishButton: finish});
  await assert.rejects(call(...prepareArgs), /safe shell folder/);
  assert.deepEqual(finish.mock.calls.map(entry => entry.arguments), [['/data', 'plan-1']]);
});

test('pending native prepares respect the per-window cap and finishing frees a slot', async () => {
  let next = 0;
  const pending = deferred<void>();
  const compile = mock.fn(async () => {
    const id = `plan-${++next}`;
    if (next < 3) await pending.promise;
    return JSON.stringify({id, origin: 'local', actions: [], shellCwd: null});
  });
  const finish = mock.fn(async (_dir: string, _id: string) => {});
  const {call, callFrom} = setup({profilesPrepareButton: compile, profilesFinishButton: finish}, {}, async () => '', {capacity: 1});

  const first = call(...prepareArgs);
  const sameWindow = assert.rejects(call(...prepareArgs), /Too many button runs/);
  pending.resolve();
  await Promise.all([first, sameWindow]);
  await assert.rejects(call(...prepareArgs), /Too many button runs/);
  assert.equal(compile.mock.callCount(), 2, 'a full window does not start another native prepare');

  const other = windowFixture(2).window;
  await callFrom(other, ...prepareArgs);
  assert.deepEqual(finish.mock.calls.map(entry => entry.arguments), [['/data', 'plan-2']]);
  await call(...finishArgs);
  assert.equal((await call(...prepareArgs) as {id: string}).id, 'plan-4');
});

test('a reserved shell index blocks a concurrent approval', async () => {
  const dialog = deferred<MessageBoxReturnValue>();
  const showMessageBox = mock.fn(() => dialog.promise);
  const {call, run} = shellFixture({showMessageBox});

  await call(...prepareArgs);
  const first = call(...shellArgs);
  await assert.rejects(call(...shellArgs), /waiting for approval/);
  assert.equal(showMessageBox.mock.callCount(), 1);
  dialog.resolve(approved);
  assert.equal(await first, 'hi');
  assert.equal(run.mock.callCount(), 1);
});

test('stale plans cannot confirm or start shell approval', async () => {
  for (const invalidation of ['expiry', 'navigation'] as const) {
    let now = 0;
    const {call, owner, run, finish} = shellFixture({
      showMessageBox: async () => assert.fail('stale plan reached consent'),
    }, {now: () => now, ttlMs: 1_000});
    await call(...prepareArgs);
    if (invalidation === 'expiry') {
      now = 1_000;
      await assert.rejects(call('profilesConfirmButton', 'plan-1'), /expired/);
    } else {
      owner.frame.url = 'file:///other/index.html';
      await assert.rejects(call(...shellArgs), /no longer belongs/);
    }
    assert.equal(run.mock.callCount(), 0, invalidation);
    assert.deepEqual(finish.mock.calls.map(entry => entry.arguments), [['/data', 'plan-1']], invalidation);
  }
});

test('window loss, navigation, expiry, finish and denial during consent prevent execution', async () => {
  for (const [invalidation, error] of [
    ['window loss', /changed while/], ['navigation', /changed while/], ['expiry', /expired while/],
    ['finish', /ended while/], ['denial', /canceled/],
  ] as const) {
    let now = 0;
    const dialog = deferred<MessageBoxReturnValue>();
    const showMessageBox = mock.fn(() => dialog.promise);
    const {call, owner, run, finish} = shellFixture({showMessageBox}, {now: () => now, ttlMs: 1_000});

    await call(...prepareArgs);
    const rejected = assert.rejects(call(...shellArgs), error, invalidation);
    assert.equal(showMessageBox.mock.callCount(), 1, invalidation);
    switch (invalidation) {
      case 'window loss': owner.state.destroyed = true; break;
      case 'navigation': owner.frame.url = 'file:///other/index.html'; break;
      case 'expiry': now = 1_000; break;
      case 'finish': await call(...finishArgs); break;
    }
    dialog.resolve(invalidation === 'denial' ? {...approved, response: 1} : approved);
    await rejected;
    assert.equal(run.mock.callCount(), 0, invalidation);
    assert.deepEqual(finish.mock.calls.map(entry => entry.arguments), [['/data', 'plan-1']], invalidation);
  }
});

test('imported confirmation rechecks the retained plan and policy in the host', async () => {
  const allowedActions = [{kind: 'command', value: 'tab.diff'}, {kind: 'prompt', value: 'hello'}];
  const profilesPrepareButton = mock.fn(async () => prepared(allowedActions, null, 'imported'));
  const {call} = setup({profilesPrepareButton});
  await call('profilesPrepareButton', 'work', 'run', context);
  assert.deepEqual(await call('profilesConfirmButton', 'plan-1'), {
    id: 'plan-1', origin: 'imported', actions: allowedActions, shellCwd: null,
  });
});

test('imported confirmation denies disallowed commands and releases the plan', async () => {
  for (const action of [
    {kind: 'command', value: 'session.new'},
    {kind: 'open', value: 'files'},
    {kind: 'theme', value: 'dark'},
    {kind: 'profile', value: 'work'},
  ]) {
    const profilesFinishButton = mock.fn(async () => {});
    const {call} = setup({
      profilesPrepareButton: async () => prepared([action], null, 'imported'),
      profilesFinishButton,
    });
    await call('profilesPrepareButton', 'work', 'run', context);
    await assert.rejects(call('profilesConfirmButton', 'plan-1'), /not allowed for imported/, JSON.stringify(action));
    assert.deepEqual(profilesFinishButton.mock.calls[0].arguments, ['/data', 'plan-1']);
    await assert.rejects(call('profilesConfirmButton', 'plan-1'), /Unknown button run/);
  }
});

test('a shell request cannot bypass a denied imported plan by skipping confirmation', async () => {
  const showMessageBox = mock.fn(async () => ({response: 0, checkboxChecked: false}));
  const profilesRunButtonShell = mock.fn(async () => null);
  const {call} = setup({
    profilesPrepareButton: async () => prepared([
      {kind: 'shell', value: 'echo hi'}, {kind: 'command', value: 'session.new'},
    ], '/tmp/work', 'imported'),
    profilesRunButtonShell,
  }, {showMessageBox});
  await call('profilesPrepareButton', 'work', 'run', context);
  await assert.rejects(call('profilesRunButtonShell', 'plan-1', 0), /not allowed for imported/);
  assert.equal(showMessageBox.mock.callCount(), 0);
  assert.equal(profilesRunButtonShell.mock.callCount(), 0);
  await assert.rejects(call('profilesConfirmButton', 'plan-1'), /Unknown button run/);
});

test('window close, renderer loss and main-frame navigation release only that window’s plans', async () => {
  for (const kind of ['closed', 'render-process-gone', 'navigation'] as const) {
    let next = 0;
    const finish = mock.fn(async (_dir: string, _id: string) => {});
    const {callFrom, owner, profiles} = setup({
      profilesPrepareButton: async () => JSON.stringify({id: `plan-${++next}`, origin: 'local', actions: [], shellCwd: null}),
      profilesFinishButton: finish,
    });
    const other = windowFixture(2);
    for (const sender of [owner, other]) profiles.watchWindow(sender.window);
    await callFrom(owner.window, ...prepareArgs);
    await callFrom(other.window, ...prepareArgs);
    await callFrom(owner.window, ...prepareArgs);
    owner.web.emit('did-start-navigation', {isMainFrame: false});
    assert.equal(finish.mock.callCount(), 0, 'subframe navigation must not release plans');

    if (kind === 'closed') owner.win.emit('closed');
    else if (kind === 'render-process-gone') owner.web.emit(kind);
    else owner.web.emit('did-start-navigation', {isMainFrame: true});

    assert.deepEqual(finish.mock.calls.map(entry => entry.arguments), [['/data', 'plan-1'], ['/data', 'plan-3']], kind);
    await assert.rejects(callFrom(owner.window, 'profilesConfirmButton', 'plan-1'), /Unknown button run/, kind);
    assert.equal((await callFrom(other.window, 'profilesConfirmButton', 'plan-2') as {id: string}).id, 'plan-2', kind);
  }
});

test('shell confirmation shows hidden characters and refuses commands too long to show whole', () => {
  assert.equal(shownShellCommand('echo hi\nls'), 'echo hi\nls');
  assert.equal(shownShellCommand('rm -rf x\u202Etxt.\tok\r'), 'rm -rf x\\u{202E}txt.\\u{9}ok\\u{D}');
  assert.equal(shownShellCommand('a\u200Bb\u2028c'), 'a\\u{200B}b\\u{2028}c');
  assert.equal(shownShellCommand('x'.repeat(2001)), null);
  assert.equal(shownShellCommand(Array(21).fill('ls').join('\n')), null);
});
