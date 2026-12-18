import type {BrowserWindow} from 'electron';
import type {AsyncApi, SessionChangesMessage} from '../shared/ipc';
import type {Request} from '../shared/request';

type Invocations = AsyncApi & {
  toggleFastRefresh(): Promise<void>;
  sessionChangesSnapshot(): Promise<SessionChangesMessage>;
};

export type DesktopHandle = <Name extends keyof Invocations, Args extends unknown[]>(
  request: Request<Args, Name>,
  run: (window: BrowserWindow, ...args: Args) => ReturnType<Invocations[NoInfer<Name>]>,
) => void;

export type ClientHandle = <Name extends keyof AsyncApi, Args extends unknown[]>(
  request: Request<Args, Name>,
  run: (owner: object, ...args: Args) => ReturnType<AsyncApi[NoInfer<Name>]>,
) => void;
