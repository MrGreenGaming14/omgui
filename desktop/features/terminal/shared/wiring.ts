import {parseProjectName} from '../../../app/shared/projectName';
import {parseSessionId} from '../../../app/shared/sessionId';
import {requestsFor} from '../../../app/shared/request';
import {assertTerminalCommand, type TerminalSnapshot} from './projectTerminal';

export interface TerminalApi {
  terminalStart(session: string, handle: string, project: string): Promise<TerminalSnapshot>;
  terminalRead(session: string, handle: string): Promise<TerminalSnapshot>;
  terminalSubmit(session: string, handle: string, command: string): Promise<void>;
  terminalStop(session: string, handle: string): Promise<void>;
}

function terminalTarget([session, handle]: readonly unknown[]): [string, string] {
  if (typeof handle !== 'string' || handle.length !== 36 ||
      !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(handle)) {
    throw new TypeError('Invalid terminal handle');
  }
  return [parseSessionId(session), handle];
}

const request = requestsFor<TerminalApi>();

export const terminalRequests = {
  terminalStart: request('terminalStart', 3, args => [...terminalTarget(args), parseProjectName(args[2])]),
  terminalRead: request('terminalRead', 2, terminalTarget),
  terminalStop: request('terminalStop', 2, terminalTarget),
  terminalSubmit: request('terminalSubmit', 3, args => {
    const command = args[2];
    assertTerminalCommand(command);
    return [...terminalTarget(args), command];
  }),
};
