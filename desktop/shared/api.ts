import type { Tile } from '../renderer/tiling/model';

export interface SessionRow {
  id: string;
  title: string;
  project: string | null;
  harness: string | null;
  node: string;
  waiting: boolean;
  bound: boolean;
  updated: number;
}

export interface PendingDecision {
  id: string;
  kind: string;
  title: string;
  body: string;
  options: { value: string; label: string }[];
  multi: boolean;
  fields: string | null;
}

export interface Transcript {
  messages: { id: string; role: string; text: string }[];
  status: string;
  working: boolean;
  decisions: PendingDecision[];
}

export interface OmguiApi {
  listSessions(): Promise<SessionRow[]>;
  transcript(id: string): Promise<Transcript>;
  harnesses(): Promise<string[]>;
  startSession(harness: string): Promise<string>;
  send(id: string, text: string): Promise<void>;
  answer(id: string, decision: string, values: string[], reason: string): Promise<void>;
  interrupt(id: string): Promise<void>;
  loadLayout(): Promise<unknown>;
  saveLayout(state: unknown): Promise<void>;
  authorizeTileWindow(tile: Tile): string | null;
}

declare global {
  interface Window {
    readonly omgui: OmguiApi;
  }
}
