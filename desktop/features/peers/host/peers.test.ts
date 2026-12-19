import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import type {BrowserWindow} from 'electron';
import type {Request} from '../../../app/shared/request';
import {peersRequests} from '../shared/wiring';
import {registerPeers, tailscaleLoginUrl, type PeersNative} from './peers';

type Handler = (window: BrowserWindow, ...args: unknown[]) => Promise<unknown>;

const idleSnapshot = JSON.stringify({
  now: 0,
  node: {running: false, startError: null, notice: null},
  tailscale: {
    mode: 'off', hostname: '', sshRouting: false, applying: false, notice: null, systemDetected: false, ready: false,
    builtin: {state: 'stopped', text: 'Stopped', tone: 'faint', hasAuthUrl: false},
    system: {text: 'off', tone: 'faint'}, systemOff: true,
  },
  peers: [], nearby: [], remoteSessions: [], sharedFolders: [], grants: [], resources: [], screen: {kind: 'panel'},
});

function harness(native: Partial<PeersNative>) {
  const handlers = new Map<string, Handler>();
  const clipboard: string[] = [];
  const folders = ['C:\\shared', 'C:\\other'];
  const handle = (request: Request<unknown[]>, run: Handler) => {
    handlers.set(request.channel, run);
  };
  const release = registerPeers(handle as never, handle as never, native as PeersNative, 'C:\\data', {
    chooseFolder: async () => folders.shift() ?? null,
    openExternal: async () => {},
    writeClipboard: text => { clipboard.push(text); },
  });
  const window = {} as BrowserWindow;
  const callFrom = async (win: BrowserWindow, name: keyof typeof peersRequests, ...args: unknown[]) => {
    const handler = handlers.get(peersRequests[name].channel);
    assert.ok(handler, `missing handler for ${name}`);
    return handler(win, ...args);
  };
  const call = (name: keyof typeof peersRequests, ...args: unknown[]) => callFrom(window, name, ...args);
  return {handlers, clipboard, window, call, callFrom, release};
}

const screen = {kind: 'remote', id: '7', peer: 'peer', peerName: 'Home', session: 's', title: 'Chat',
  canDrive: true, canFork: true, notice: null};

test('another client cannot see or displace a leased peer screen and disconnect releases it', async () => {
  const opened = JSON.stringify({...JSON.parse(idleSnapshot), screen});
  const closed: string[] = [];
  const {window, call, callFrom, release} = harness({
    peersOpenRemoteSession: async () => opened,
    peersSnapshot: async () => opened,
    peersCloseScreen: async (_, id) => { closed.push(id); return idleSnapshot; },
  });
  const other = {} as BrowserWindow;
  await call('peersOpenRemoteSession', 'peer', 's');
  assert.deepEqual((await call('peersSnapshot') as {screen: unknown}).screen, screen);
  assert.deepEqual((await callFrom(other, 'peersSnapshot') as {screen: unknown}).screen, {kind: 'panel'});
  await assert.rejects(callFrom(other, 'peersOpenRemoteSession', 'peer', 's'), /already open/);
  await assert.rejects(callFrom(other, 'peersCloseScreen', '7'), /closed/);
  assert.deepEqual(closed, []);
  release(window);
  assert.deepEqual(closed, ['7']);
  assert.deepEqual((await callFrom(other, 'peersOpenRemoteSession', 'peer', 's') as {screen: unknown}).screen, screen);
});

test('a late open after disconnect cannot replace a new client screen', async () => {
  const closed: string[] = [];
  const {window, call, callFrom, release} = harness({
    peersOpenRemoteSession: async () => JSON.stringify({...JSON.parse(idleSnapshot), screen}),
    peersCloseScreen: async (_, id) => { closed.push(id); return idleSnapshot; },
  });
  const opening = call('peersOpenRemoteSession', 'peer', 's');
  release(window);
  const other = callFrom({} as BrowserWindow, 'peersOpenRemoteSession', 'peer', 's');
  await assert.rejects(other, /already open/);
  await assert.rejects(opening, /closed/);
  assert.deepEqual(closed, ['7']);
});
test('peer keys reach the host clipboard through the registered handler', async () => {
  const key = 'a'.repeat(64);
  const {clipboard, call} = harness({});
  await call('peersCopyKey', key);
  assert.deepEqual(clipboard, [key]);
});

test('a grant may only share the single, window-bound folder picker result', async () => {
  const key = 'a'.repeat(64);
  const tokenGrant = (resource: string) => ({
    peer: key, resource, permission: 'view', ttlHours: 1, reshare: false, futureSessions: false, sshConfirmed: false,
  });
  const issueGrant = mock.fn(async (_dataDir: string, _input: string, _folder: string | null) => idleSnapshot);
  const {call, callFrom, window} = harness({peersIssueGrant: issueGrant});

  await assert.rejects(call('peersIssueGrant', tokenGrant('folder')), /Choose a folder to share first/);
  await assert.rejects(call('peersIssueGrant', tokenGrant('pick-unknown')), /Choose a folder to share first/);
  assert.equal(issueGrant.mock.callCount(), 0);

  const picked = await call('peersChooseFolder') as {token: string; folder: string};
  assert.equal(picked.folder, 'C:\\shared');
  assert.match(picked.token, /^pick-[0-9a-f-]{36}$/);

  await call('peersIssueGrant', tokenGrant(picked.token));
  assert.equal(issueGrant.mock.callCount(), 1);
  assert.equal(issueGrant.mock.calls[0]!.arguments[2], 'C:\\shared');
  assert.deepEqual(JSON.parse(issueGrant.mock.calls[0]!.arguments[1] as string), tokenGrant('folder'));

  await assert.rejects(call('peersIssueGrant', tokenGrant(picked.token)), /Choose a folder to share first/);
  assert.equal(issueGrant.mock.callCount(), 1);

  const other = await call('peersChooseFolder') as {token: string; folder: string};
  const otherWindow = {} as BrowserWindow;
  await assert.rejects(callFrom(otherWindow, 'peersIssueGrant', tokenGrant(other.token)), /Choose a folder to share first/);
  assert.equal(issueGrant.mock.callCount(), 1);
  await assert.rejects(callFrom(window, 'peersIssueGrant', tokenGrant(other.token)), /Choose a folder to share first/);

  await call('peersIssueGrant', tokenGrant('{"Prompt":{}}'));
  assert.equal(issueGrant.mock.callCount(), 2);
  assert.equal(issueGrant.mock.calls[1]!.arguments[2], null);
});

test('a picker token expires without ever reaching the native layer', async () => {
  mock.timers.enable({apis: ['Date'], now: 1_000});
  try {
    const key = 'a'.repeat(64);
    const issueGrant = mock.fn(async () => idleSnapshot);
    const {call} = harness({peersIssueGrant: issueGrant});
    const picked = await call('peersChooseFolder') as {token: string};
    mock.timers.tick(10 * 60_000 + 1);
    await assert.rejects(call('peersIssueGrant', {
      peer: key, resource: picked.token, permission: 'view', ttlHours: 1, reshare: false, futureSessions: false, sshConfirmed: false,
    }), /Choose a folder to share first/);
    assert.equal(issueGrant.mock.callCount(), 0);
  } finally {
    mock.timers.reset();
  }
});

test('only an https Tailscale login link is opened or copied', () => {
  assert.equal(tailscaleLoginUrl('https://login.tailscale.com/a/abc'), 'https://login.tailscale.com/a/abc');
  for (const bad of [null, undefined, '', 'http://login.tailscale.com/a/abc', 'javascript:alert(1)', 'not a url']) {
    assert.throws(() => tailscaleLoginUrl(bad), /sign-in link/, String(bad));
  }
});
