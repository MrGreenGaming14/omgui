import type {BrowserWindow} from 'electron';
import type {Request} from '../shared/request';

export type ClientHandle<Owner extends object = object> = <Args extends unknown[], Result extends Promise<unknown>>(
  request: Request<Args, Result>,
  run: (owner: Owner, ...args: Args) => NoInfer<Result>,
) => void;

export type DesktopHandle = ClientHandle<BrowserWindow>;
