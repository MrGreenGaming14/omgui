import type {RemoteShellKey, RemoteShellState, RemoteShellOverview, RemoteShellRead} from './api';
import {type Json, text, record, isInt} from '../../../app/shared/validation';

export const REMOTE_SHELL_POLL_MS = 200;
export const REMOTE_SHELL_STATE_MS = 2_000;
const MAX_OUTPUT = 256 * 1024;
const MAX_ROWS = 256;
export const REMOTE_SHELL_KEYS: Record<RemoteShellKey, string> = {interrupt: '\x03', eof: '\x04'};

function list(value: unknown, label: string): unknown[] {
  if (!Array.isArray(value) || value.length > MAX_ROWS) throw new TypeError(`Invalid ${label}`);
  return value;
}

const states: readonly RemoteShellState[] = ['connecting', 'running', 'exited', 'failed'];

function shellStatus(row: Json): {state: RemoteShellState; message: string | null} {
  if (!states.includes(row.state as RemoteShellState)) throw new TypeError('Invalid remote shell state');
  return {state: row.state as RemoteShellState, message: row.message == null ? null : text(row.message, 'remote shell message')};
}

export function parseNativeId(value: unknown, label = 'remote shell id'): string {
  if (typeof value !== 'string' || !/^[1-9][0-9]{0,19}$/.test(value)) throw new TypeError(`Invalid ${label}`);
  return value;
}

export function parseHostName(value: unknown): string {
  if (typeof value !== 'string' || !value || value.length > 255 || /[\s\u0000-\u001f\u007f/\\]/.test(value)) {
    throw new TypeError('Invalid remote host');
  }
  return value;
}

export function parseRemoteShellOverview(json: string): RemoteShellOverview {
  const value = record(JSON.parse(json), 'remote shells');
  return {
    hosts: list(value.hosts, 'remote hosts').map(parseHostName),
    problems: list(value.problems, 'remote host problems').map(problem => text(problem, 'remote host problem')),
    shells: list(value.shells, 'remote shells').map(row => {
      const shell = record(row, 'remote shell');
      return {id: parseNativeId(shell.id), host: parseHostName(shell.host), ...shellStatus(shell)};
    }),
    hostKeys: list(value.hostKeys, 'host keys').map(row => {
      const key = record(row, 'host key');
      if (!isInt(key.port, 0, 65_535) || typeof key.changed !== 'boolean') {
        throw new TypeError('Invalid host key');
      }
      return {
        id: parseNativeId(key.id, 'host key prompt'), host: text(key.host, 'host key'), hostname: text(key.hostname, 'host key'),
        port: key.port, keyType: text(key.keyType, 'host key'), fingerprint: text(key.fingerprint, 'host key'), changed: key.changed,
      };
    }),
  };
}

export function parseRemoteShellRead(json: string): RemoteShellRead {
  const value = record(JSON.parse(json), 'remote shell output');
  if (!isInt(value.cursor, 0, Number.MAX_SAFE_INTEGER) || typeof value.truncated !== 'boolean') {
    throw new TypeError('Invalid remote shell output');
  }
  return {...shellStatus(value), output: text(value.output, 'remote shell output', MAX_OUTPUT), cursor: value.cursor, truncated: value.truncated};
}
