import {
  parseRemoteShellOverview, parseRemoteShellRead, REMOTE_SHELL_KEYS, remoteShellRequests as requests,
} from '../shared/remoteShell';
import type {DesktopHandle} from './feature-host';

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

/** Shells run on configured remote hosts only; the renderer names a host, never a command to run here. */
export function registerRemoteShell(handle: DesktopHandle, native: RemoteShellNative, dataDir: string): void {
  handle(requests.remoteShellState, async () => parseRemoteShellOverview(await native.remoteShellState(dataDir)));
  handle(requests.remoteShellOpen, async (_window, host) => {
    const id = await native.remoteShellOpen(dataDir, host);
    if (!/^[1-9][0-9]*$/.test(id)) throw new TypeError('Invalid native remote shell id');
    return id;
  });
  handle(requests.remoteShellRead, async (_window, id, cursor) => parseRemoteShellRead(await native.remoteShellRead(dataDir, id, cursor)));
  // A command line ends with a carriage return, which is what Enter sends to a terminal.
  handle(requests.remoteShellSubmit, (_window, id, command) => native.remoteShellWrite(dataDir, id, `${command}\r`));
  handle(requests.remoteShellKey, (_window, id, key) => native.remoteShellWrite(dataDir, id, REMOTE_SHELL_KEYS[key]));
  handle(requests.remoteShellClose, (_window, id) => native.remoteShellClose(dataDir, id));
  handle(requests.remoteShellAnswerHostKey, (_window, prompt, trust) => native.remoteShellAnswerHostKey(dataDir, prompt, trust));
}
