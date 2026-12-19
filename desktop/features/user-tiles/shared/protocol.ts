import type {TileEvent, TileNode, TileState} from './api';

export interface Render extends TileState {
  instance: string;
  source: string;
  sessionRead: boolean;
  event: TileEvent | null;
}

export type Request = Render | {release: string};
export type Result = {node: TileNode; persist?: unknown} | {error: string};
