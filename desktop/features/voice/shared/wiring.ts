import {requestsFor} from '../../../app/shared/request';
import type {VoiceApi} from './api';
import {hexToken} from '../../../app/shared/validation';
import {parseSessionId} from '../../../app/shared/sessionId';

const request = requestsFor<VoiceApi>({
  activation: {
    voiceStart: 'Starting live voice requires a user gesture.',
  },
});

function scope([session, token]: readonly unknown[]): [session: string, token: string] {
  const id = hexToken(token, 'live voice token');
  return [parseSessionId(session), id];
}

export const voiceRequests = {
  voiceAvailable: request('voiceAvailable', 1, ([session]) => [parseSessionId(session)]),
  voiceStart: request('voiceStart', null, (args): [string, string, string?] => {
    if (args.length === 2) return scope(args);
    const offer = args[2];
    if (args.length !== 3 || typeof offer !== 'string' || offer.length > 65536 || !offer.startsWith('v=0\r\n')) {
      throw new TypeError('Invalid live voice offer');
    }
    return [...scope(args), offer];
  }),
  voiceStatus: request('voiceStatus', 2, scope),
  voiceMute: request('voiceMute', 3, args => {
    const muted = args[2];
    if (typeof muted !== 'boolean') throw new TypeError('Invalid live voice mute state');
    return [...scope(args), muted];
  }),
  voiceStop: request('voiceStop', 2, scope),
};
