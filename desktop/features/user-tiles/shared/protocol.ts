import type {TileEvent, TileNode} from './api';

export interface TileState {
  saved: unknown;
  snapshot: {session: string; busy: boolean; status: string; messages: {role: string; text: string}[]} | null;
}

export interface Render extends TileState {
  instance: string;
  source: string;
  sessionRead: boolean;
  event: TileEvent | null;
}

export type Request = Render | {release: string};
export type Result = {node: TileNode; persist?: unknown} | {error: string};
