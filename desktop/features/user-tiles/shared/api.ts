import type {Capability, ExtensionManifest, ExtensionState, RpcResponse} from '../../extensions/shared/api';

export type UserTileInstance = `user:${string}:${string}`;

export function isUserTileDefinitionId(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= 64 &&
    !/[^a-z0-9-]/.test(value) && !/^(?:aux|con|nul|prn|com[1-9]|lpt[1-9])$/.test(value);
}

export function parseUserTileInstance(value: unknown): { definitionId: string } | null {
  if (typeof value !== 'string' || value.length > 106 || !value.startsWith('user:')) return null;
  const separator = value.indexOf(':', 5);
  if (separator < 0 || value.length - separator !== 37) return null;
  const definitionId = value.slice(5, separator);
  if (!isUserTileDefinitionId(definitionId) ||
      !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(value.slice(separator + 1))) {
    return null;
  }
  return { definitionId };
}

export interface TileState {
  events?: {method: string; params: unknown}[];
  saved: unknown;
  snapshot: {session: string; busy: boolean; status: string; messages: {role: string; text: string}[]} | null;
}

export interface UserTilesApi {
  userTileRpc(instance: string, revision: string, frame: string): Promise<RpcResponse>;
  userTileAction(instance: string, revision: string, session: string, cmd: string): Promise<unknown>;
  userTilePermissions(id: string, revision: string, grant: boolean): Promise<void>;
  userTiles(revision: string | null): Promise<UserTileCatalog | null>;
  saveUserTile(definition: UserTileInput): Promise<void>;
  grantUserTile(id: string, allow: boolean): Promise<void>;
  userTileState(instance: string, revision: string, session: string | null): Promise<TileState>;
  persistUserTile(instance: string, revision: string, value: string): Promise<void>;
}

export const MAX_USER_TILE_TITLE_BYTES = 128;
export const MAX_USER_TILE_SOURCE_BYTES = 65_536;

export const tilePermissions: ReadonlyArray<readonly [Capability, string]> = [
  ['storage.extension', 'Read and write this extension’s storage'],
  ['sessions.read', 'Read sessions and subscribe to events'],
  ['sessions.spawn', 'Start child sessions'],
  ['sessions.send', 'Send prompts and interrupt sessions'],
  ['sessions.notice', 'Post session notices'],
  ['exec.gated', 'Request reviewed shell commands'],
];

export interface UserTileInput {
  permissions?: readonly Capability[];
  id: string;
  title: string;
  source: string;
  sessionRead: boolean;
}

export interface UserTileDef extends UserTileInput {
  manifest: ExtensionManifest;
  extension?: ExtensionState;
  outdated: boolean;
  multiple: boolean;
  granted: boolean;
  revision: string;
}

export interface UnavailableUserTile {
  id: string;
  title: string;
  scriptPath: string;
}

export interface UserTileCatalog {
  revision: string;
  definitions: UserTileDef[];
  unavailable: UnavailableUserTile[];
  notices: string[];
}

export interface TileNode {
  type: string;
  id?: string;
  props?: Record<string, unknown>;
  children?: TileNode[];
}

export interface TileEvent {
  kind: 'press' | 'toggle' | 'change' | 'submit' | 'select' | 'sort' | 'expand';
  id: string;
  value: unknown;
}

const PROFILE_USER_TAB = /^tile\.([a-z0-9-]+)(?:#[1-9][0-9]*)?$/;

export function newUserTile(id: string, instance: string = crypto.randomUUID()): UserTileInstance {
  return `user:${id}:${instance}`;
}

export function userTileFromProfile(tab: string, newInstanceId: () => string) {
  const match = PROFILE_USER_TAB.exec(tab);
  return match && newUserTile(match[1], newInstanceId());
}

export function userTileProfileWriter() {
  const instances = new Map<string, number>();
  return (tile: string) => {
    const user = parseUserTileInstance(tile);
    if (!user) return;
    const n = (instances.get(user.definitionId) ?? 0) + 1;
    instances.set(user.definitionId, n);
    return n === 1 ? `tile.${user.definitionId}` : `tile.${user.definitionId}#${n}`;
  };
}
