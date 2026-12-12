import type {BrowserWindow} from 'electron';
import type {Request} from '../shared/request';

/** Registers an operation behind the main renderer's sender and argument checks. */
export type DesktopHandle = <Args extends unknown[]>(request: Request<Args>,
  run: (window: BrowserWindow, ...args: Args) => Promise<unknown>) => void;
