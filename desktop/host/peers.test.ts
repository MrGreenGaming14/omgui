import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import type {BrowserWindow} from 'electron';
import type {Request} from '../shared/request';
import {peersRequests} from '../shared/peers';
import {registerPeers, type PeersNative} from './peers';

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
  const opened: string[] = [];
  const folders = ['C:\\shared', 'C:\\other', 'C:\\private'];
  registerPeers(((request: Request<unknown[]>, run: Handler) => {
    handlers.set(request.channel, run);
  }) as never, native as PeersNative, 'C:\\data', {
    chooseFolder: async () => folders.shift() ?? null,
    openExternal: async url => { opened.push(url); },
    writeClipboard: text => { clipboard.push(text); },
  });
  const window = {} as BrowserWindow;
  const callFrom = (win: BrowserWindow, name: keyof typeof peersRequests, ...args: unknown[]) => {
    const handler = handlers.get(peersRequests[name].channel);
    assert.ok(handler, `missing handler for ${name}`);
    return handler(win, ...args);
  };
  const call = (name: keyof typeof peersRequests, ...args: unknown[]) => callFrom(window, name, ...args);
  return {clipboard, opened, call, callFrom};
}

const peer = 'a'.repeat(64);
const grantInput = (resource: string) => ({
  peer, resource, permission: 'view', ttlHours: 1,
  reshare: false, futureSessions: false, sshConfirmed: false,
});

test('a grant may only share the single, window-bound folder picker result', async () => {
  const issueGrant = mock.fn(async (_dataDir: string, _input: string, _folder: string | null) => idleSnapshot);
  const {call, callFrom} = harness({peersIssueGrant: issueGrant});
  const denied = /Choose a folder to share first/;
  await assert.rejects(call('peersIssueGrant', grantInput('folder')), denied);
  await assert.rejects(call('peersIssueGrant', grantInput('pick-unknown')), denied);

  const old = await call('peersChooseFolder') as {token: string};
  const picked = await call('peersChooseFolder') as {token: string; folder: string};
  assert.notEqual(old.token, picked.token);
  assert.equal(picked.folder, 'C:\\other');
  await assert.rejects(call('peersIssueGrant', grantInput(old.token)), denied, 'a new pick invalidates the unused result');
  await call('peersIssueGrant', grantInput(picked.token));
  await assert.rejects(call('peersIssueGrant', grantInput(picked.token)), denied, 'a redeemed token cannot be replayed');

  const bound = await call('peersChooseFolder') as {token: string};
  await assert.rejects(callFrom({} as BrowserWindow, 'peersIssueGrant', grantInput(bound.token)), denied);
  await assert.rejects(call('peersIssueGrant', grantInput(bound.token)), denied, 'failed cross-window redemption also consumes the token');

  const prompt = grantInput('{"Prompt":{}}');
  await call('peersIssueGrant', prompt);
  assert.deepEqual(issueGrant.mock.calls.map(({arguments: [dir, input, folder]}) => [dir, JSON.parse(input), folder]),
    [['C:\\data', grantInput('folder'), 'C:\\other'], ['C:\\data', prompt, null]]);
});

test('a picker token expires without ever reaching the native layer', async t => {
  let now = 1_000;
  t.mock.method(Date, 'now', () => now);
  const {call} = harness({peersIssueGrant: async () => assert.fail('expired grant reached native')});
  const picked = await call('peersChooseFolder') as {token: string};
  now += 10 * 60_000;
  await assert.rejects(call('peersIssueGrant', grantInput(picked.token)), /Choose a folder to share first/);
});

test('both browser and clipboard handlers accept only an HTTPS login link from native', async () => {
  let url: string | null = null;
  const {call, opened, clipboard} = harness({peersTailscaleAuthUrl: async () => url});
  for (const bad of [null, 'http://login.tailscale.com/a/abc', 'javascript:alert(1)', 'not a url']) {
    url = bad;
    await assert.rejects(call('peersOpenTailscaleLogin'), /sign-in link/, String(bad));
    await assert.rejects(call('peersCopyTailscaleLogin'), /sign-in link/, String(bad));
  }
  url = 'https://login.tailscale.com/a/abc';
  await call('peersOpenTailscaleLogin');
  await call('peersCopyTailscaleLogin');
  assert.deepEqual(opened, [url]);
  assert.deepEqual(clipboard, [url]);
});
