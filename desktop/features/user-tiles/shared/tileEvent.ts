import type {TileEvent} from '../../../app/shared/api';
import {fitsUtf8} from '../../../app/shared/ipc';

export const MAX_TILE_EVENT_BYTES = 16_384;

export function fitsTileEventBudget(event: TileEvent): boolean {
  return (typeof event.value !== 'string' || event.value.length <= MAX_TILE_EVENT_BYTES) &&
    fitsUtf8(JSON.stringify(event), MAX_TILE_EVENT_BYTES);
}
