import type {ThemeEdit, ThemeApi} from './api';
import {requestsFor} from '../../../app/shared/request';

function parseEdit([action]: readonly unknown[]): [ThemeEdit] {
  if (!action || typeof action !== 'object' || Array.isArray(action)) throw new TypeError('Expected one theme edit');
  const e = action as Record<string, unknown>;
  const id = typeof e.id === 'string' && e.id.length <= 128 && /^[a-z0-9-]+$/.test(e.id) ? e.id : null;
  const name = typeof e.name === 'string' && e.name.trim().length > 0 && e.name.length <= 256 && !e.name.includes('\0') ? e.name : null;
  switch (e.kind) {
    case 'select': case 'delete': if (id) return [{kind: e.kind, id}]; break;
    case 'override':
      if (typeof e.key === 'string' && e.key.length <= 160 && /^[a-z][a-z0-9_]*(?:\.[a-z0-9_]+)+$/.test(e.key) &&
        (e.value === null || (typeof e.value === 'string' && e.value.length <= 4096 && !e.value.includes('\0')))) {
        return [{kind: e.kind, key: e.key, value: e.value}];
      }
      break;
    case 'plain': if (typeof e.value === 'boolean') return [{kind: e.kind, value: e.value}]; break;
    case 'export': if (id && name) return [{kind: e.kind, id, name}]; break;
    case 'save': if (id && name && typeof e.includeSizing === 'boolean' && typeof e.extend === 'boolean') {
      return [{kind: e.kind, id, name, includeSizing: e.includeSizing, extend: e.extend}];
    }
  }
  throw new TypeError('Invalid theme edit');
}

const request = requestsFor<ThemeApi>();

export const themeRequests = {
  themeRead: request('themeRead', null, (args): [boolean, string?] => {
    const [dark, revision] = args;
    if (args.length < 1 || args.length > 2 || typeof dark !== 'boolean' ||
      !(revision === undefined || (typeof revision === 'string' && revision.length <= 256))) throw new TypeError('Invalid theme read');
    return revision === undefined ? [dark] : [dark, revision];
  }),
  themeEdit: request('themeEdit', 1, parseEdit),
};
