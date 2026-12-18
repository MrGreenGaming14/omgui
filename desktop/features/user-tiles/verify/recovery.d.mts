import type {BrowserWindow} from 'electron';
import type {exerciseUserTiles, interceptSessionConsent} from './user-tile.mjs';

export function recover(context: {
  root: string;
  env: NodeJS.ProcessEnv;
  open(options?: {flags: string[]; timeout: number}): Promise<unknown>;
  fixture(): Promise<unknown>;
  journal(): Promise<unknown>;
}): Promise<void>;

export function restore(
  window: BrowserWindow, root: string, consent: ReturnType<typeof interceptSessionConsent>,
  exercise: () => ReturnType<typeof exerciseUserTiles>,
): Promise<void>;
