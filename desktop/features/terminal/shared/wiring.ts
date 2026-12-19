import {parseSessionId} from '../../../app/shared/sessionId';
import {requestsFor} from '../../../app/shared/request';
import {type TerminalApi, assertTerminalCommand} from './api';
import {parseProjectName} from '../../../app/shared/projectName';

function terminalTarget([session, handle]: readonly unknown[]): [string, string] {
  if (typeof handle !== 'string' || handle.length !== 36 ||
      !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(handle)) {
    throw new TypeError('Invalid terminal handle');
  }
  return [parseSessionId(session), handle];
}

const request = requestsFor<TerminalApi>({
  activation: {
    terminalStart: 'Using the local shell requires a user gesture.',
    terminalSubmit: 'Using the local shell requires a user gesture.',
  },
});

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
