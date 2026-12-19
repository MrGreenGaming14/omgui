import {jamTiles} from '../../jam/shared/api';
import {surfaceTiles} from '../../surfaces/shared/api';
import {type UserTileInstance, parseUserTileInstance} from '../../user-tiles/shared/api';

export const DETACHED_DOCUMENT_RESOURCE_TYPES = ['stylesheet', 'font', 'image'] as const;

export const BUILTIN_TILES = [
  'sidebar', 'chat', 'composer', 'decisions', 'notes', 'files', 'terminal', 'process-manager', ...Object.keys(surfaceTiles) as (keyof typeof surfaceTiles)[], 'diff',
  ...Object.keys(jamTiles) as (keyof typeof jamTiles)[], 'agents', 'jobs', 'session', 'session-activity', 'btw', 'harnesses', 'tools', 'usage', 'screen.updates',
  'appearance', 'sandbox', 'screen.sessions', 'screen.projects', 'screen.models', 'screen.agents', 'screen.workflows',
  'profiles', 'buttons', 'peers', 'screen.peers', 'remote-shell', 'blank',
] as const;
export type BuiltinTile = (typeof BUILTIN_TILES)[number];

export const LEGACY_TILE_IDS: Readonly<Record<string, BuiltinTile>> = {
  'screen.decisions': 'decisions',
};
export type Tile = BuiltinTile | UserTileInstance;
export type Pane = {type: 'pane'; id: string; tabs: Tile[]; active: Tile};
export type Split = {type: 'split'; id: string; axis: 'row' | 'column'; ratio: number; first: Tree; second: Tree};
export type Tree = Pane | Split;
export type Placement = {split: string; beside: string; axis: Split['axis']; ratio: number; after: boolean};
export type HiddenPane = Pane & {placement?: Placement};
export type LayoutState = {root: Tree; focus: string; locked: boolean; maximized: string | null; hidden?: HiddenPane[]};
const builtinTileSet = new Set<string>(BUILTIN_TILES);

export function isBuiltinTile(tile: unknown): tile is BuiltinTile {
  return typeof tile === 'string' && builtinTileSet.has(tile);
}

export function isTile(tile: unknown): tile is Tile {
  return isBuiltinTile(tile) || parseUserTileInstance(tile) !== null;
}

export function resolveTileId(raw: string): Tile | null {
  const mapped = Object.hasOwn(LEGACY_TILE_IDS, raw) ? LEGACY_TILE_IDS[raw] : raw;
  return isTile(mapped) ? mapped : null;
}

export interface LayoutApi {
  loadLayout(): Promise<unknown>;
  saveLayout(state: unknown): Promise<void>;
  authorizeTileWindow(tile: Tile): string | null;
}
