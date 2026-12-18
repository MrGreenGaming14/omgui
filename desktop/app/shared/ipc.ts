import type {OmguiApi, SessionChanges} from './api';

export type AsyncApi = Omit<OmguiApi, 'host' | 'onHarnessesChanged' | 'webAccess' | 'fastRefresh' | 'watchSessionChanges' | 'onNotesCloseRequested' | 'authorizeTileWindow'>;

const MAX_NODE_ID = '18446744073709551615';

export interface SessionChangesMessage {
  revision: number;
  changes: SessionChanges | null;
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
