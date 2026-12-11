import assert from 'node:assert/strict';
import {EventEmitter} from 'node:events';
import {test, mock} from 'node:test';
import type {BrowserWindow} from 'electron';
import {accountsRequests, type AccountLoginState} from '../shared/accounts';
import {createOmguiBridge} from './bridge';
import type {DesktopHandle} from './feature-host';
import {registerAccounts, type AccountsNative} from './accounts';

const dataDir = '/fixture';
const sessionId = '0123456789abcdef0123456789abcdef';
const ticket = 'fedcba9876543210fedcba9876543210';

function fakeWindow(id: number): BrowserWindow {
  const webContents = new EventEmitter();
  return {id, webContents} as unknown as BrowserWindow;
}

function setup(native: AccountsNative) {
  const handlers = new Map<string, (window: BrowserWindow, args: unknown[]) => Promise<unknown>>();
  const handle: DesktopHandle = (request, run) => {
    handlers.set(request.channel, async (window, args) => run(window, ...request.parse(args)));
  };
  const opened: string[] = [];
  const copied: string[] = [];
  registerAccounts(handle, native, dataDir, {
    openExternal: async url => { opened.push(url); },
    writeClipboard: text => { copied.push(text); },
  });
  const invoke = (window: BrowserWindow, channel: string, ...args: unknown[]) =>
    handlers.get(channel)!(window, args);
  return {invoke, opened, copied};
}

function baseNative(overrides: Partial<AccountsNative> = {}): AccountsNative {
  return {
    accountsList: async () => '[]',
    accountsLogin: async () => JSON.stringify({
      sessionId,
      seq: 2,
      phase: 'browser',
      url: 'https://auth.example/authorize',
      copyUrl: 'http://localhost:8123/launch-secret',
      urlSeq: 2,
      autoOpen: true,
      instructions: null,
      progress: null,
      prompt: null,
      account: null,
      error: null,
    }),
    accountsLoginUpdates: async () => null,
    accountsLoginInput: async () => {},
    accountsLoginCancel: async () => {},
    accountsCredentials: async () => JSON.stringify([
      {ticket, label: 'Personal', detail: 'OAuth', active: true},
    ]),
    accountsSignOut: async () => JSON.stringify({remainingSource: null}),
    ...overrides,
  };
}

test('auto-opens login URL once via shell.openExternal, hides copyUrl from renderer, and opens/copies by session ID', async () => {
  const win1 = fakeWindow(1);
  const win2 = fakeWindow(2);
  let pollCount = 0;
  const {invoke, opened, copied} = setup(baseNative({
    accountsLoginUpdates: async () => {
      pollCount++;
      return JSON.stringify({
        sessionId,
        seq: pollCount === 1 ? 3 : 4,
        phase: pollCount === 1 ? 'browser' : 'succeeded',
        url: 'https://auth.example/authorize',
        copyUrl: 'http://localhost:8123/launch-secret',
        urlSeq: 2,
        autoOpen: true,
        instructions: null,
        progress: 'Checking browser…',
        prompt: null,
        account: pollCount === 1 ? null : 'Personal',
        error: null,
      });
    },
  }));

  const state = await invoke(win1, accountsRequests.accountsLogin.channel, {harness: 'omp', provider: 'anthropic'}) as AccountLoginState;
  assert.equal(state.displayUrl, 'https://auth.example/authorize');
  assert.equal(state.hasCopyUrl, true);
  assert.ok(!JSON.stringify(state).includes('launch-secret'));
  assert.deepEqual(opened, ['https://auth.example/authorize']);

  // Another window cannot open or copy this login session.
  await assert.rejects(invoke(win2, accountsRequests.accountsLoginOpenUrl.channel, sessionId), /no longer available/);
  await assert.rejects(invoke(win2, accountsRequests.accountsLoginCopyUrl.channel, sessionId), /no longer available/);

  await invoke(win1, accountsRequests.accountsLoginOpenUrl.channel, sessionId);
  await invoke(win1, accountsRequests.accountsLoginCopyUrl.channel, sessionId);
  assert.deepEqual(opened, ['https://auth.example/authorize', 'https://auth.example/authorize']);
  assert.deepEqual(copied, ['http://localhost:8123/launch-secret']);

  // Progress update with unchanged urlSeq does not re-trigger auto-open.
  const next = await invoke(win1, accountsRequests.accountsLoginUpdates.channel, sessionId, 2, 0) as AccountLoginState;
  assert.equal(next.progress, 'Checking browser…');
  assert.equal(opened.length, 2);

  // Terminal update closes the session for further browser opens.
  const done = await invoke(win1, accountsRequests.accountsLoginUpdates.channel, sessionId, 3, 0) as AccountLoginState;
  assert.equal(done.phase, 'succeeded');
  await assert.rejects(invoke(win1, accountsRequests.accountsLoginOpenUrl.channel, sessionId), /already ended/);
});

test('sign-out tickets are window-scoped and single-use', async () => {
  const win1 = fakeWindow(1);
  const win2 = fakeWindow(2);
  const signOuts: string[] = [];
  const {invoke} = setup(baseNative({
    accountsSignOut: async (_dir, _harness, _provider, usedTicket) => {
      signOuts.push(usedTicket);
      return JSON.stringify({remainingSource: null});
    },
  }));

  const key = {harness: 'omp', provider: 'anthropic'};
  await invoke(win1, accountsRequests.accountsCredentials.channel, key);
  await assert.rejects(invoke(win2, accountsRequests.accountsSignOut.channel, key, ticket), /expired/);
  await invoke(win1, accountsRequests.accountsSignOut.channel, key, ticket);
  await assert.rejects(invoke(win1, accountsRequests.accountsSignOut.channel, key, ticket), /expired/);
  assert.deepEqual(signOuts, [ticket]);
});

test('bridge requires user activation for opening browser, copying URL, and signing out', async () => {
  let active = false;
  const invoke = mock.fn(async () => ({remainingSource: null}));
  const api = createOmguiBridge({invoke, sendSync: () => assert.fail('Unexpected sync IPC')}, () => active);
  const key = {harness: 'omp', provider: 'anthropic'};

  await assert.rejects(api.accountsLoginOpenUrl(sessionId), /user gesture/);
  await assert.rejects(api.accountsLoginCopyUrl(sessionId), /user gesture/);
  await assert.rejects(api.accountsSignOut(key, ticket), /user gesture/);
  assert.equal(invoke.mock.callCount(), 0);

  active = true;
  await api.accountsLoginOpenUrl(sessionId);
  await api.accountsLoginCopyUrl(sessionId);
  await api.accountsSignOut(key, ticket);
  assert.equal(invoke.mock.callCount(), 3);
});
