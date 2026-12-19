import {requestsFor} from '../../../app/shared/request';
import type {RemoteShellApi, RemoteShellKey} from './api';
import {parseHostName, parseNativeId} from './remoteShell';
import {isInt} from '../../../app/shared/validation';
import {assertTerminalCommand} from '../../terminal/shared/api';

const request = requestsFor<RemoteShellApi>({
  gesture: {
    remoteShellOpen: 'Opening a remote shell requires a user gesture.',
    remoteShellSubmit: 'Using a remote shell requires a user gesture.',
    remoteShellKey: 'Using a remote shell requires a user gesture.',
    remoteShellAnswerHostKey: 'Trusting a remote host key requires a user gesture.',
  },
});

export const remoteShellRequests = {
  remoteShellState: request('remoteShellState', 0, (): [] => []),
  remoteShellOpen: request('remoteShellOpen', 1, ([host]): [string] => [parseHostName(host)]),
  remoteShellRead: request('remoteShellRead', 2, ([id, cursor]): [string, number] => {
    if (!isInt(cursor, 0, Number.MAX_SAFE_INTEGER)) throw new TypeError('Invalid remote shell cursor');
    return [parseNativeId(id), cursor];
  }),
  remoteShellSubmit: request('remoteShellSubmit', 2, ([id, command]): [string, string] => {
    assertTerminalCommand(command);
    return [parseNativeId(id), command];
  }),
  remoteShellKey: request('remoteShellKey', 2, ([id, key]): [string, RemoteShellKey] => {
    if (key !== 'interrupt' && key !== 'eof') throw new TypeError('Invalid remote shell key');
    return [parseNativeId(id), key];
  }),
  remoteShellClose: request('remoteShellClose', 1, ([id]): [string] => [parseNativeId(id)]),
  remoteShellAnswerHostKey: request('remoteShellAnswerHostKey', 2, ([prompt, trust]): [string, boolean] => {
    if (typeof trust !== 'boolean') throw new TypeError('Invalid host key answer');
    return [parseNativeId(prompt, 'host key prompt'), trust];
  }),
};
