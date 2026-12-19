import {parseNativeId, parseRemoteShellOverview, parseRemoteShellRead, REMOTE_SHELL_KEYS} from '../shared/remoteShell';
import {remoteShellRequests as requests} from '../shared/wiring';
import type {ClientHandle, DesktopHandle} from '../../../app/host/api';

export interface RemoteShellNative {
  remoteShellState(dataDir: string): Promise<string>;
  remoteShellOpen(dataDir: string, host: string): Promise<string>;
  remoteShellRead(dataDir: string, id: string, cursor: number): Promise<string>;
  remoteShellWrite(dataDir: string, id: string, input: string): Promise<void>;
  remoteShellClose(dataDir: string, id: string): Promise<void>;
  remoteShellAnswerHostKey(dataDir: string, prompt: string, trust: boolean): Promise<void>;
}

export const REMOTE_SHELL_NATIVE_EXPORTS = [
  'remoteShellState', 'remoteShellOpen', 'remoteShellRead', 'remoteShellWrite', 'remoteShellClose', 'remoteShellAnswerHostKey',
] as const satisfies readonly (keyof RemoteShellNative)[];

export function registerRemoteShell(handle: DesktopHandle, client: ClientHandle, native: RemoteShellNative, dataDir: string) {
  const shells = new WeakMap<object, Set<string>>();
  function owned(owner: object, id: string) {
    const ids = shells.get(owner);
    if (!ids?.has(id)) throw new Error('This remote shell is closed.');
    return ids;
  }
  client(requests.remoteShellState, async owner => {
    const state = parseRemoteShellOverview(await native.remoteShellState(dataDir));
    const ids = shells.get(owner);
    state.shells = ids ? state.shells.filter(shell => ids.has(shell.id)) : [];
    return state;
  });
  client(requests.remoteShellOpen, async (owner, host) => {
    let ids = shells.get(owner);
    if (!ids) shells.set(owner, ids = new Set());
    const id = parseNativeId(await native.remoteShellOpen(dataDir, host));
    if (ids !== shells.get(owner)) {
      await native.remoteShellClose(dataDir, id);
      throw new Error('This remote shell is closed.');
    }
    ids.add(id);
    return id;
  });
  client(requests.remoteShellRead, async (owner, id, cursor) => {
    owned(owner, id);
    return parseRemoteShellRead(await native.remoteShellRead(dataDir, id, cursor));
  });
  function write(owner: object, id: string, input: string) {
    owned(owner, id);
    return native.remoteShellWrite(dataDir, id, input);
  }
  client(requests.remoteShellSubmit, (owner, id, command) => write(owner, id, command + '\r'));
  client(requests.remoteShellKey, (owner, id, key) => write(owner, id, REMOTE_SHELL_KEYS[key]));
  client(requests.remoteShellClose, async (owner, id) => {
    const ids = owned(owner, id);
    await native.remoteShellClose(dataDir, id);
    ids.delete(id);
  });
  handle(requests.remoteShellAnswerHostKey, (_window, prompt, trust) => native.remoteShellAnswerHostKey(dataDir, prompt, trust));
  return (owner: object) => {
    const ids = shells.get(owner);
    if (!ids) return;
    shells.delete(owner);
    for (const id of ids) void native.remoteShellClose(dataDir, id).catch(error => console.warn('Closing remote shell failed:', error));
  };
}
