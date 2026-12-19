import type {BrowserWindow, MessageBoxOptions, MessageBoxReturnValue} from 'electron';
import {parseUpdatesOverview} from '../shared/updates';
import {updateProductNames, type ManagedUpdateProduct, type UpdateChannel} from '../shared/api';
import {updatesRequests} from '../shared/wiring';
import type {DesktopHandle} from '../../../app/host/api';

export interface UpdatesNative {
  updatesOverview(dataDir: string): Promise<string>;
  updatesCheck(dataDir: string): Promise<string>;
  updatesSetChannel(dataDir: string, channel: UpdateChannel): Promise<string>;
  updatesDownload(dataDir: string, id: ManagedUpdateProduct, version: string): Promise<string>;
  updatesInstall(dataDir: string, id: Exclude<ManagedUpdateProduct, 'app'>, version: string): Promise<string>;
  updatesInstallApp(dataDir: string, version: string): Promise<string>;
  updatesRestoreApp(dataDir: string, version: string): Promise<string>;
}

interface UpdateHost {
  isPackaged: boolean;
  showMessageBox(window: BrowserWindow, options: MessageBoxOptions): Promise<MessageBoxReturnValue>;
  approveRestore(window: BrowserWindow): Promise<boolean>;
  restart(executable: string): void;
}

export function registerUpdates(handle: DesktopHandle, native: UpdatesNative, dataDir: string, host: UpdateHost) {
  const sourceOnly = 'Desktop self-update is available in packaged Electron builds. Update this source checkout separately.';
  function overview(json: string) {
    const result = parseUpdatesOverview(json);
    if (!host.isPackaged) {
      result.previousAppVersion = null;
      result.restoredAppVersion = null;
      const desktop = result.products.find(product => product.id === 'app');
      if (desktop) { desktop.action = null; desktop.blocked = sourceOnly; }
    }
    return result;
  }
  function requireInstallable(id: ManagedUpdateProduct) {
    if (id === 'app' && !host.isPackaged) throw new Error(sourceOnly);
  }
  handle(updatesRequests.updatesOverview, async () => overview(await native.updatesOverview(dataDir)));
  handle(updatesRequests.updatesCheck, async () => overview(await native.updatesCheck(dataDir)));
  handle(updatesRequests.updatesSetChannel, async (_window, channel) =>
    overview(await native.updatesSetChannel(dataDir, channel)));
  handle(updatesRequests.updatesDownload, async (_window, id, version) => {
    requireInstallable(id);
    return overview(await native.updatesDownload(dataDir, id, version));
  });

  let confirming = false;
  handle(updatesRequests.updatesRestoreApp, async (window, version) => {
    requireInstallable('app');
    if (confirming) throw new Error('Another update is already being reviewed');
    confirming = true;
    try {
      const frame = window.webContents.mainFrame;
      const current = () => !window.isDestroyed() && !window.webContents.isDestroyed() && window.webContents.mainFrame === frame;
      const {response} = await host.showMessageBox(window, {
        type: 'warning',
        title: 'Restore previous desktop version?',
        message: `Restore Oh My GUI ${version} and restart?`,
        detail: 'Close active sessions first. The desktop will verify the previous installation. This does not restore older copies of your data or settings. Back up your data before switching versions.',
        buttons: ['Cancel', 'Restore and restart'],
        defaultId: 0, cancelId: 0, noLink: true,
      });
      if (response !== 1 || !current() || !await host.approveRestore(window) || !current()) return null;
      const executable = await native.updatesRestoreApp(dataDir, version);
      host.restart(executable);
      return null;
    } finally {
      confirming = false;
    }
  });
  handle(updatesRequests.updatesInstall, async (window, id, version) => {
    requireInstallable(id);
    if (confirming) throw new Error('Another update is already being reviewed');
    confirming = true;
    try {
      const frame = window.webContents.mainFrame;
      const desktop = id === 'app';
      const {response} = await host.showMessageBox(window, {
        type: 'warning',
        title: desktop ? 'Install desktop update?' : 'Install harness update?',
        message: desktop ? `Install Oh My GUI ${version} and restart?` : `Check and install ${updateProductNames[id]} ${version}?`,
        detail: desktop
          ? 'The desktop will verify the release, stop active sessions, and restart in the updated version. Cancel to keep working.'
          : 'The desktop runs compatibility checks before activating the download. If any check fails, the desktop keeps your current version. Active sessions must be closed first.',
        buttons: ['Cancel', desktop ? 'Install and restart' : 'Check and install'],
        defaultId: 0,
        cancelId: 0,
        noLink: true,
      });
      if (response !== 1 || window.isDestroyed() || window.webContents.isDestroyed() || window.webContents.mainFrame !== frame) return null;
      if (id === 'app') {
        const executable = await native.updatesInstallApp(dataDir, version);
        host.restart(executable);
        return null;
      }
      return overview(await native.updatesInstall(dataDir, id, version));
    } finally {
      confirming = false;
    }
  });
}
