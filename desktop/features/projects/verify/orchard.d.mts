import type {BrowserWindow} from 'electron';

export function prepareOrchard(env: NodeJS.ProcessEnv, root: string): Promise<void>;
export function selectOrchard(window: BrowserWindow): Promise<void>;
