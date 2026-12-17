import {decodeWire, encodeWire} from '../../features/web/shared/wiring';
import {bridgeRequests, requests} from './ipc';

export const webProtocol = {
  decodeWire,
  encodeWire,
  snapshot: bridgeRequests.sessionChangesSnapshot.channel,
  awaitDelivery: requests.awaitDelivery.channel,
};
