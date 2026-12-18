import {MAIN_WINDOW_TILE_KEY} from '../shared/window';
import type {Tile} from '../../features/tiling/shared/api';
import {isBuiltinTile, parseUserTileInstance} from '../../features/tiling/shared/wiring';

export function tilePlacementKey(tile: Tile): string | null {
  if (parseUserTileInstance(tile)) return tile;
  if (isBuiltinTile(tile)) return `tile:${tile}`;
  return null;
}

export function parseStoredTileKey(value: unknown): string | null {
  if (value === MAIN_WINDOW_TILE_KEY) return MAIN_WINDOW_TILE_KEY;
  if (typeof value !== 'string') return null;
  if (value.startsWith('tile:')) return isBuiltinTile(value.slice(5)) ? value : null;
  return parseUserTileInstance(value) ? value : null;
}
