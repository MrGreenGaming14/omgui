import type {ClientHandle} from '../../../app/host/api';
import {terminalRequests as requests} from '../shared/wiring';
import {ProjectTerminalHost} from './projectTerminal';

type ResolveRoot = (session: string, project: string) => Promise<string>;

export function registerTerminalActions<Owner extends object>(handle: ClientHandle<Owner>, root: ResolveRoot,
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

export function registerBrowserTerminals(handle: ClientHandle, root: ResolveRoot,
  confirm: (folder: string, signal: AbortSignal) => Promise<boolean>) {
  return registerTerminalActions(handle, root, (_, folder, signal) => confirm(folder, signal));
}
