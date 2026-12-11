import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import type {BrowserWindow} from 'electron';
import type {Request} from '../shared/ipc';
import type {ProfileButton} from '../shared/profiles';
import {registerProfiles, type ProfileDialogs, type ProfilesNative} from './profiles';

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

const frame = {};
const window = {
  isDestroyed: () => false,
  webContents: {isDestroyed: () => false, mainFrame: frame},
} as unknown as BrowserWindow;

function setup(native: Partial<ProfilesNative>, dialogs: Partial<ProfileDialogs> = {}, openPath = async (_folder: string) => '') {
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
    ...native,
  };
  registerProfiles(<Args extends unknown[]>(request: Request<Args>, run: (window: BrowserWindow, ...args: Args) => Promise<unknown>) => {
    handlers.set(request.channel, async (sender, ...args) => run(sender, ...request.parse(args)));
  }, complete, '/data', openPath, {
    showSaveDialog: async () => ({canceled: true, filePath: ''}),
    showOpenDialog: async () => ({canceled: true, filePaths: []}),
    ...dialogs,
  }, () => false);
  const call = (channel: string, ...args: unknown[]) => handlers.get(`omgui:${channel}`)!(window, ...args);
  return {call};
}

test('profile edits pass validated JSON to the native module and return a parsed snapshot', async () => {
  const profilesSaveButton = mock.fn(async (_dir: string, _json: string) => JSON.stringify(snapshot));
  const profilesSaveBar = mock.fn(async (_dir: string, _json: string) => JSON.stringify(snapshot));
  const {call} = setup({profilesSaveButton, profilesSaveBar});

  assert.deepEqual(await call('profilesSnapshot'), snapshot);
  assert.deepEqual(await call('profilesSaveButton', {previousId: null, button, bars: []}), snapshot);
  assert.deepEqual(profilesSaveButton.mock.calls[0].arguments, [
    '/data', JSON.stringify({previousId: null, button, bars: []}),
  ]);
  assert.deepEqual(await call('profilesSaveBar', {kind: 'add', id: 'top', place: 'topbar'}), snapshot);
  assert.equal(profilesSaveBar.mock.calls[0].arguments[1], JSON.stringify({kind: 'add', id: 'top', place: 'topbar'}));

  await assert.rejects(call('profilesSaveButton', {previousId: null, button, bars: []}, 'extra'), /expects 1 arguments/);
  await assert.rejects(call('profilesDeleteButton', 'Run'), /Invalid button ID/);
  assert.equal(profilesSaveButton.mock.callCount(), 1);
});

test('the active folder opens only after the native module resolves it', async () => {
  const profilesActiveFolder = mock.fn(async (_dir: string) => '/data/profiles/work');
  const open = mock.fn(async (_folder: string) => '');
  const {call} = setup({profilesActiveFolder}, {}, open);
  assert.equal(await call('profilesOpenFolder'), undefined);
  assert.deepEqual(profilesActiveFolder.mock.calls[0].arguments, ['/data']);
  assert.deepEqual(open.mock.calls[0].arguments, ['/data/profiles/work']);

  const failing = setup({}, {}, async () => 'no file manager');
  await assert.rejects(failing.call('profilesOpenFolder'), /Could not open the profile folder: no file manager/);
});

test('export uses the host save dialog and never takes a destination from the renderer', async () => {
  const profilesExport = mock.fn(async (_dir: string, _slug: string, _path: string) =>
    JSON.stringify({path: '/tmp/out.omgui-profile', warnings: ['a warning']}));
  const showSaveDialog = mock.fn(async () => ({canceled: false, filePath: '/tmp/out.omgui-profile'}));
  const {call} = setup({profilesExport}, {showSaveDialog});

  assert.deepEqual(await call('profilesExport', 'work'), {path: '/tmp/out.omgui-profile', warnings: ['a warning']});
  assert.deepEqual(profilesExport.mock.calls[0].arguments, ['/data', 'work', '/tmp/out.omgui-profile']);
  await assert.rejects(call('profilesExport', 'work', '/tmp/elsewhere'), /expects 1 arguments/);

  const cancelled = setup({profilesExport}, {showSaveDialog: async () => ({canceled: true, filePath: ''})});
  assert.equal(await cancelled.call('profilesExport', 'work'), null);
  assert.equal(profilesExport.mock.callCount(), 1);
});

test('a window that closes during the dialog gets no import or export', async () => {
  let destroyed = false;
  const profilesImport = mock.fn(async () => JSON.stringify({slug: 'work', warnings: [], snapshot}));
  const {call} = setup({profilesImport}, {
    showSaveDialog: async () => { destroyed = true; return {canceled: false, filePath: '/tmp/in.omgui-profile'}; },
  });
  const closing = {
    isDestroyed: () => destroyed,
    webContents: {isDestroyed: () => false, mainFrame: frame},
  } as unknown as BrowserWindow;
  const handlers = new Map<string, Handler>();
  registerProfiles(<Args extends unknown[]>(request: Request<Args>, run: (window: BrowserWindow, ...args: Args) => Promise<unknown>) => {
    handlers.set(request.channel, async (sender, ...args) => run(sender, ...request.parse(args)));
  }, {
    profilesSnapshot: async () => JSON.stringify(snapshot),
    profilesSwitch: async () => JSON.stringify(snapshot),
    profilesCreate: async () => JSON.stringify({createdSlug: 'work', snapshot}),
    profilesRename: async () => JSON.stringify(snapshot),
    profilesDelete: async () => JSON.stringify(snapshot),
    profilesSaveLayout: async () => JSON.stringify(snapshot),
    profilesExport: async () => JSON.stringify({path: '/tmp/x', warnings: []}),
    profilesImport,
    profilesActiveFolder: async () => '/data/profiles/work',
    profilesSaveButton: async () => JSON.stringify(snapshot),
    profilesDeleteButton: async () => JSON.stringify(snapshot),
    profilesSaveBar: async () => JSON.stringify(snapshot),
  }, '/data', async () => '', {
    showSaveDialog: async () => { destroyed = true; return {canceled: false, filePath: '/tmp/x.omgui-profile'}; },
    showOpenDialog: async () => ({canceled: false, filePaths: ['/tmp/in.omgui-profile']}),
  }, () => false);
  const closingCall = (channel: string, ...args: unknown[]) => handlers.get(`omgui:${channel}`)!(closing, ...args);

  assert.equal(await closingCall('profilesExport', 'work'), null);
  assert.equal(await closingCall('profilesImport'), null);
  assert.equal(profilesImport.mock.callCount(), 0);

  assert.equal(await call('profilesImport'), null, 'the default dialog cancels');
});
