import {dialog} from 'electron';
import {
  parseUpdatesOverview, updateProductNames, updatesRequests,
  type ManagedUpdateProduct, type UpdateChannel,
} from '../shared/updates';
import type {DesktopHandle} from './feature-host';

export interface UpdatesNative {
  updatesOverview(dataDir: string): Promise<string>;
  updatesCheck(dataDir: string): Promise<string>;
  updatesSetChannel(dataDir: string, channel: UpdateChannel): Promise<string>;
  updatesDownload(dataDir: string, id: ManagedUpdateProduct, version: string): Promise<string>;
  updatesInstall(dataDir: string, id: ManagedUpdateProduct, version: string): Promise<string>;
}

export function registerUpdates(handle: DesktopHandle, native: UpdatesNative, dataDir: string) {
  handle(updatesRequests.updatesOverview, async () => parseUpdatesOverview(await native.updatesOverview(dataDir)));
  handle(updatesRequests.updatesCheck, async () => parseUpdatesOverview(await native.updatesCheck(dataDir)));
  handle(updatesRequests.updatesSetChannel, async (_window, channel) =>
    parseUpdatesOverview(await native.updatesSetChannel(dataDir, channel)));
  handle(updatesRequests.updatesDownload, async (_window, id, version) =>
    parseUpdatesOverview(await native.updatesDownload(dataDir, id, version)));

  let confirming = false;
  handle(updatesRequests.updatesInstall, async (window, id, version) => {
    if (confirming) throw new Error('Another update is already being reviewed');
    confirming = true;
    try {
      const frame = window.webContents.mainFrame;
      const {response} = await dialog.showMessageBox(window, {
        type: 'warning',
        title: 'Install harness update?',
        message: `Check and install ${updateProductNames[id]} ${version}?`,
        detail: 'The desktop runs compatibility checks before activating the download. If any check fails, the desktop keeps your current version. Active sessions must be closed first.',
        buttons: ['Cancel', 'Check and install'],
        defaultId: 0,
        cancelId: 0,
        noLink: true,
      });
      if (response !== 1 || window.isDestroyed() || window.webContents.isDestroyed() || window.webContents.mainFrame !== frame) return null;
      return parseUpdatesOverview(await native.updatesInstall(dataDir, id, version));
    } finally {
      confirming = false;
    }
  });
}
