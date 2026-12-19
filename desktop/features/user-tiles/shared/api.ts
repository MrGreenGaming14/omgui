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

export interface UserTilesApi {
  userTiles(revision: string | null): Promise<UserTileCatalog | null>;
  userTilePreview(source: string, sessionRead: boolean): Promise<TileNode>;
  saveUserTile(definition: UserTileInput): Promise<void>;
  grantUserTile(id: string, allow: boolean): Promise<void>;
  runUserTile(instance: string, session: string | null, event: TileEvent | null, revision: string): Promise<TileNode>;
}

export const MAX_USER_TILE_TITLE_BYTES = 128;
export const MAX_USER_TILE_SOURCE_BYTES = 65_536;

export interface UserTileInput {
  id: string;
  title: string;
  source: string;
  sessionRead: boolean;
}

export interface UserTileDef extends UserTileInput {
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
