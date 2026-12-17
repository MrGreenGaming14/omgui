import type {OmguiApi, SessionChanges} from './api';
import {parseSessionId} from './sessionId';
export {fitsUtf8} from './validation';

export type AsyncApi = Omit<OmguiApi, 'webAccess' | 'fastRefresh' | 'watchSessionChanges' | 'onNotesCloseRequested' | 'authorizeTileWindow'>;

const MAX_NODE_ID = '18446744073709551615';

export interface SessionChangesMessage {
  revision: number;
  changes: SessionChanges | null;
}

export function parseSentImageKey(value: unknown): string {
  if (typeof value !== 'string' || value.length !== 25 || !/^[A-Za-z0-9]{24}[1-8]$/.test(value)) {
    throw new TypeError('Invalid sent image key');
  }
  return value;
}

export function isHarnessId(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= 64 &&
    !/[^A-Za-z0-9_-]/.test(value);
}

export function isNodeId(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= MAX_NODE_ID.length &&
    !/[^0-9]/.test(value) && value[0] !== '0' &&
    (value.length < MAX_NODE_ID.length || value <= MAX_NODE_ID);
}

export function parseFullOutputId(value: unknown): [sessionId: string, callId: string] {
  if (typeof value !== 'string' || value.length > 149) throw new TypeError('Invalid full output reference');
  const colon = value.indexOf(':');
  if (colon < 1 || !isNodeId(value.slice(colon + 1))) throw new TypeError('Invalid full output reference');
  return [parseSessionId(value.slice(0, colon)), value];
}

export function hasExactKeys(value: unknown, keys: readonly string[]): value is Record<string, unknown> {
  if (value === null || typeof value !== 'object') return false;
  const proto: unknown = Object.getPrototypeOf(value);
  return (proto === Object.prototype || proto === null) &&
    Reflect.ownKeys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
}

export function parseStream(value: unknown): string {
  if (typeof value !== 'string' || !value || value.length > 128) throw new TypeError('Invalid transcript stream');
  return value;
}
