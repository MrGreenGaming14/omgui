export const MAX_USER_TILE_TITLE_BYTES = 128;
export const MAX_USER_TILE_SOURCE_BYTES = 65_536;

export interface UserTileInput {
  id: string;
  title: string;
  source: string;
  sessionRead: boolean;
}

export interface UserTileDef extends UserTileInput {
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
