import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {Request} from '../../../app/shared/request';
import {remoteShellRequests} from '../shared/remoteShell';
import {registerRemoteShell, type RemoteShellNative} from './remoteShell';

function harness(open: () => Promise<string>) {
  const closed: string[] = [];
  const handlers = new Map<string, (owner: object, ...args: unknown[]) => Promise<unknown>>();
  function handle(request: Request<unknown[]>, run: (owner: object, ...args: unknown[]) => Promise<unknown>) {
    handlers.set(request.channel, run);
  }
  const native: Partial<RemoteShellNative> = {
    remoteShellOpen: open,
    remoteShellState: async () => JSON.stringify({hosts: ['work'], problems: [], hostKeys: [],
      shells: ['1', '2'].map(id => ({id, state: 'running', host: 'work'}))}),
    remoteShellClose: async (_, id) => { closed.push(id); },
  };
  const release = registerRemoteShell(handle as never, handle as never, native as RemoteShellNative, 'data');
  const call = (owner: object, name: keyof typeof remoteShellRequests, ...args: unknown[]) =>
    handlers.get(remoteShellRequests[name].channel)!(owner, ...args);
  return {closed, call, release};
}

test('clients can only see and close their own shells and disconnect closes the remaining ones', async () => {
  let id = 0;
  const {closed, call, release} = harness(async () => String(++id));
  const first = {}, other = {};
  await call(first, 'remoteShellOpen', 'work');
  await call(other, 'remoteShellOpen', 'work');
  const state = await call(first, 'remoteShellState') as {shells: {id: string}[]};
  assert.deepEqual(state.shells.map(row => row.id), ['1']);
  await assert.rejects(call(first, 'remoteShellClose', '2'), /closed/);
  release(first);
  assert.deepEqual(closed, ['1']);
  await call(other, 'remoteShellClose', '2');
  release(other);
  assert.deepEqual(closed, ['1', '2']);
});

test('a disconnect during open closes the new shell', async () => {
  const {closed, call, release} = harness(async () => '1');
  const owner = {};
  const opening = call(owner, 'remoteShellOpen', 'work');
  release(owner);
  await assert.rejects(opening, /closed/);
  assert.deepEqual(closed, ['1']);
});
