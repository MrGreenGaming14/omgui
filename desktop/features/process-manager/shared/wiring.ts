import {requestsFor} from '../../../app/shared/request';
import {type ProcessManagerApi, MAX_TRUSTED_WORKSPACES, parseWorkloadGroupId, parseStopTicket} from './api';
import {int} from '../../../app/shared/validation';

const request = requestsFor<ProcessManagerApi>();

export const processManagerRequests = {
  processManagerSnapshot: request('processManagerSnapshot', 0, (): [] => []),
  processManagerRustStatus: request('processManagerRustStatus', 0, (): [] => []),
  processManagerRustTrust: request('processManagerRustTrust', 0, (): [] => []),
  processManagerRustRevoke: request('processManagerRustRevoke', 1, ([index]): [number] => [
    int(index, 0, MAX_TRUSTED_WORKSPACES - 1, 'trusted workspace index'),
  ]),
  processManagerInterrupt: request('processManagerInterrupt', 1, ([groupId]): [string] => [
    parseWorkloadGroupId(groupId),
  ]),
  processManagerPause: request('processManagerPause', 1, ([groupId]): [string] => [
    parseWorkloadGroupId(groupId),
  ]),
  processManagerResume: request('processManagerResume', 1, ([groupId]): [string] => [
    parseWorkloadGroupId(groupId),
  ]),
  processManagerRequestStop: request('processManagerRequestStop', 1, ([groupId]): [string] => [
    parseWorkloadGroupId(groupId),
  ]),
  processManagerConfirmStop: request('processManagerConfirmStop', 2, ([groupId, ticket]): [string, string] => [
    parseWorkloadGroupId(groupId),
    parseStopTicket(ticket),
  ]),
};
