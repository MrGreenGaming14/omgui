import {requestsFor} from '../../../app/shared/request';
import type {UsageApi} from './api';
import {parseSessionId} from '../../../app/shared/sessionId';

const request = requestsFor<UsageApi>();

export const usageRequests = {
  usageReport: request('usageReport', 2, ([mode, refresh]) => {
    if ((mode !== 'history' && mode !== 'live') || typeof refresh !== 'boolean') {
      throw new TypeError('Invalid usage request');
    }
    return [mode, refresh];
  }),
  usageRedeemReset: request('usageRedeemReset', 1, ([target]) => {
    if (typeof target !== 'string' || !/^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/.test(target)) {
      throw new TypeError('Invalid usage reset ticket');
    }
    return [target];
  }),
  sessionUsage: request('sessionUsage', 1, ([id]) => [parseSessionId(id)]),
};
