import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import type {BrowserWindow} from 'electron';
import type {Request} from '../shared/ipc';
import {peersRequests} from '../shared/peers';
import {registerPeers, tailscaleLoginUrl, type PeersNative} from './peers';

type Handler = (window: BrowserWindow, ...args: unknown[]) => Promise<unknown>;

function harness(native: Partial<PeersNative>) {
  const handlers = new Map<string, Handler>();
  const clipboard: string[] = [];
  const folders = ['C:\\shared'];
  registerPeers(((request: Request<unknown[]>, run: Handler) => {
    handlers.set(request.channel, run);
  }) as never, native as PeersNative, 'C:\\data', {
    chooseFolder: async () => folders.shift() ?? null,
    openExternal: async () => {},
    writeClipboard: text => { clipboard.push(text); },
  });
  const window = {} as BrowserWindow;
  const call = (name: keyof typeof peersRequests, ...args: unknown[]) => {
    const handler = handlers.get(peersRequests[name].channel);
    assert.ok(handler, `missing handler for ${name}`);
    return handler(window, ...args);
  };
  return {handlers, clipboard, call};
}

test('peer keys reach the host clipboard through the registered handler', async () => {
  const key = 'a'.repeat(64);
  const {clipboard, call} = harness({});
  await call('peersCopyKey', key);
  assert.deepEqual(clipboard, [key]);
});

test('a grant may only share the folder the host dialog returned', async () => {
  const key = 'a'.repeat(64);
  const grant = {peer: key, resource: 'folder', permission: 'view', ttlHours: 1, reshare: false, futureSessions: false, sshConfirmed: false};
  const issueGrant = mock.fn(async (_dataDir: string, _input: string, _folder: string | null) => JSON.stringify({
    now: 0,
    node: {running: false, startError: null, notice: null},
    tailscale: {
      mode: 'off', hostname: '', sshRouting: false, applying: false, notice: null, systemDetected: false, ready: false,
      builtin: {state: 'stopped', text: 'Stopped', tone: 'faint', hasAuthUrl: false},
      system: {text: 'off', tone: 'faint'}, systemOff: true,
    },
    peers: [], nearby: [], remoteSessions: [], sharedFolders: [], grants: [], resources: [], screen: {kind: 'panel'},
  }));
  const {call} = harness({peersIssueGrant: issueGrant});

  await assert.rejects(call('peersIssueGrant', grant), /Choose a folder to share first/);
  assert.equal(issueGrant.mock.callCount(), 0);

  assert.equal(await call('peersChooseFolder'), 'C:\\shared');
  const snapshot = await call('peersIssueGrant', grant) as {node: {running: boolean}};
  assert.equal(snapshot.node.running, false);
  assert.equal(issueGrant.mock.callCount(), 1);
  assert.equal(issueGrant.mock.calls[0]!.arguments[2], 'C:\\shared');

  await call('peersIssueGrant', {...grant, resource: '{"Prompt":{}}'});
  assert.equal(issueGrant.mock.callCount(), 2);
  assert.equal(issueGrant.mock.calls[1]!.arguments[2], null);
});

test('only an https Tailscale login link is opened or copied', () => {
  assert.equal(tailscaleLoginUrl('https://login.tailscale.com/a/abc'), 'https://login.tailscale.com/a/abc');
  for (const bad of [null, undefined, '', 'http://login.tailscale.com/a/abc', 'javascript:alert(1)', 'not a url']) {
    assert.throws(() => tailscaleLoginUrl(bad), /sign-in link/, String(bad));
  }
});
