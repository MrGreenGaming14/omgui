import {CHOSEN_FOLDER, isPeerKeyShape, MAX_GRANT_HOURS, type GrantRequest, type Permission, type ResourceRow} from '../shared/peers';

export type PeerSort = 'name' | 'online' | 'seen' | 'version';
export const PEER_SORTS: readonly {value: PeerSort; label: string}[] = [
  {value: 'name', label: 'Name'},
  {value: 'online', label: 'Online first'},
  {value: 'seen', label: 'Recently seen'},
  {value: 'version', label: 'App version'},
];

export interface Contact {
  key: string;
  name: string;
  source: string;
  online: boolean;
  seenMs: number | null;
  appVersion: string;
}

function version(text: string): number[] | null {
  const match = /^v?(\d+)\.(\d+)\.(\d+)/.exec(text.trim());
  return match ? match.slice(1).map(Number) : null;
}

/** Highest version first; peers without a readable version last. */
function compareVersions(a: string, b: string): number {
  const [left, right] = [version(a), version(b)];
  if (!left || !right) return left ? -1 : right ? 1 : 0;
  for (let i = 0; i < 3; i++) if (left[i] !== right[i]) return right[i]! - left[i]!;
  return 0;
}

/** The native panel's filter and sort: name, key, or source match; ties break by name, then key. */
export function arrangeContacts<T extends Contact>(rows: readonly T[], filter: string, sort: PeerSort): T[] {
  const term = filter.trim().toLowerCase();
  const kept = term ? rows.filter(row => [row.name, row.key, row.source].some(field => field.toLowerCase().includes(term))) : [...rows];
  return kept.sort((a, b) => {
    const order = sort === 'online' ? Number(b.online) - Number(a.online)
      : sort === 'seen' ? (b.seenMs ?? -1) - (a.seenMs ?? -1)
      : sort === 'version' ? compareVersions(a.appVersion, b.appVersion)
      : 0;
    if (order) return order;
    const name = a.name.toLowerCase().localeCompare(b.name.toLowerCase());
    return name || (a.key < b.key ? -1 : a.key > b.key ? 1 : 0);
  });
}

export const INVALID_KEY = 'Invalid public key';
export const OWN_KEY = "This is this node's own key";

/** Shown under the add-peer field as the user types; the host checks the key again. */
export function keyProblem(input: string, own: string | undefined): string | null {
  const key = input.trim();
  if (!key) return null;
  if (!isPeerKeyShape(key)) return INVALID_KEY;
  const bare = key.replace(/^ed25519\//, '').toLowerCase();
  return own && bare === own.toLowerCase() ? OWN_KEY : null;
}

export function shortKey(key: string): string {
  return key.slice(0, 12);
}

export interface GrantForm {
  resource: string | null;
  permission: Permission;
  ttlHours: string;
  reshare: boolean;
  futureSessions: boolean;
  sshConfirmed: boolean;
}

export const emptyGrantForm: GrantForm = {
  resource: null, permission: 'fork', ttlHours: '24', reshare: false, futureSessions: false, sshConfirmed: false,
};

/** A folder chosen in the host dialog behaves like a folder resource. */
export const chosenFolderResource = (folder: string): ResourceRow => ({
  key: CHOSEN_FOLDER, label: `Folder ${folder}`, permissions: ['view', 'drive'], initial: 'view', prompt: false, ssh: false,
});

/** Choosing another resource resets the permission and confirmations, as in the native form. */
export function selectResource(form: GrantForm, resource: ResourceRow): GrantForm {
  if (form.resource === resource.key) return form;
  return {...form, resource: resource.key, permission: resource.initial, futureSessions: false, sshConfirmed: false};
}

function ttlHours(text: string): number | null {
  if (!/^\d+$/.test(text.trim())) return null;
  const hours = Number(text.trim());
  return hours >= 1 && hours <= MAX_GRANT_HOURS ? hours : null;
}

/** The request for a ready form, or null while something is missing. */
export function grantRequest(form: GrantForm, peer: string | null, resource: ResourceRow | undefined): GrantRequest | null {
  const hours = ttlHours(form.ttlHours);
  if (!peer || !resource || hours === null || !resource.permissions.includes(form.permission)) return null;
  if (resource.ssh && !form.sshConfirmed) return null;
  return {
    peer, resource: resource.key, permission: form.permission, ttlHours: hours, reshare: form.reshare,
    futureSessions: resource.prompt && form.futureSessions, sshConfirmed: resource.ssh && form.sshConfirmed,
  };
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ['KiB', 'MiB', 'GiB', 'TiB'];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit++; }
  return `${value < 10 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}

export function joinFolderPath(dir: string, name: string): string {
  return dir ? `${dir}/${name}` : name;
}

/** Breadcrumbs from the share root: `[label, path]` pairs. */
export function folderCrumbs(folder: string, path: string): [string, string][] {
  const root = folder.split(/[\\/]/).filter(Boolean).pop() ?? folder;
  const parts = path.split('/').filter(Boolean);
  return [[root, ''], ...parts.map((part, i): [string, string] => [part, parts.slice(0, i + 1).join('/')])];
}

export function scanNotice(found: number): string {
  return `Tailnet scan found ${found} node${found === 1 ? '' : 's'}`;
}
