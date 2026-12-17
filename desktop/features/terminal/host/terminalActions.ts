import type {Request} from '../../../app/shared/request';
import {terminalRequests as requests, type TerminalApi} from '../shared/wiring';
import {ProjectTerminalHost} from './projectTerminal';

type TerminalHandle<Owner> = <Name extends keyof TerminalApi, Args extends unknown[]>(
  request: Request<Args, Name>,
  run: (owner: Owner, ...args: Args) => ReturnType<TerminalApi[NoInfer<Name>]>,
) => void;

type ResolveRoot = (session: string, project: string) => Promise<string>;

export function registerTerminalActions<Owner extends object>(handle: TerminalHandle<Owner>, root: ResolveRoot,
  confirm: (owner: Owner, folder: string, signal: AbortSignal) => Promise<boolean>) {
  const terminals = new ProjectTerminalHost();
  handle(requests.terminalStart, (owner, session, id, project) => terminals.start({
    owner, session, handle: id, resolveRoot: () => root(session, project),
    confirm: (folder, signal) => confirm(owner, folder, signal),
  }));
  handle(requests.terminalRead, async (owner, session, id) => terminals.read(owner, session, id));
  handle(requests.terminalSubmit, (owner, session, id, command) => terminals.submit(owner, session, id, command));
  handle(requests.terminalStop, async (owner, session, id) => terminals.stop(owner, session, id));
  return (owner: Owner) => terminals.closeWindow(owner);
}

export function registerBrowserTerminals(handle: TerminalHandle<object>, root: ResolveRoot,
  confirm: (folder: string, signal: AbortSignal) => Promise<boolean>) {
  return registerTerminalActions(handle, root, (_, folder, signal) => confirm(folder, signal));
}
