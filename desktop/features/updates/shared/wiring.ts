import {requestsFor} from '../../../app/shared/request';
import type {UpdatesApi, ManagedUpdateProduct, UpdateChannel} from './api';
import {isManagedUpdateProduct, isUpdateChannel} from './updates';

const request = requestsFor<UpdatesApi>();

function parseVersion(version: unknown): string {
  if (typeof version !== 'string' || version.length > 256 ||
      !/^\d+\.\d+\.\d+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/.test(version) ||
      /[^0-9A-Za-z+.-]/.test(version)) {
    throw new TypeError('Invalid update version');
  }
  return version;
}

function parseTarget([id, version]: readonly unknown[]): [ManagedUpdateProduct, string] {
  if (!isManagedUpdateProduct(id)) throw new TypeError('Invalid update target');
  return [id, parseVersion(version)];
}

export const updatesRequests = {
  updatesOverview: request('updatesOverview', 0, (): [] => []),
  updatesCheck: request('updatesCheck', 0, (): [] => []),
  updatesSetChannel: request('updatesSetChannel', 1, ([channel]): [UpdateChannel] => {
    if (!isUpdateChannel(channel)) throw new TypeError('Invalid app update channel');
    return [channel];
  }),
  updatesDownload: request('updatesDownload', 2, parseTarget),
  updatesInstall: request('updatesInstall', 2, parseTarget),
  updatesRestoreApp: request('updatesRestoreApp', 1, ([version]): [string] => [parseVersion(version)]),
};
