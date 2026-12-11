import type {
  BrowserWindow, OpenDialogOptions, OpenDialogReturnValue, SaveDialogOptions, SaveDialogReturnValue,
} from 'electron';
import {
  parseProfileCreateResult,
  parseProfileExportResult,
  parseProfileImportResult,
  parseProfilesSnapshot,
  profilesRequests,
} from '../shared/profiles';
import type {DesktopHandle} from './feature-host';

/** The Electron file dialogs, injected so the host handlers can be tested without Electron. */
export interface ProfileDialogs {
  showSaveDialog(window: BrowserWindow, options: SaveDialogOptions): Promise<SaveDialogReturnValue>;
  showOpenDialog(window: BrowserWindow, options: OpenDialogOptions): Promise<OpenDialogReturnValue>;
}

export interface ProfilesNative {
  profilesSnapshot(dataDir: string): Promise<string>;
  profilesSwitch(dataDir: string, slug: string): Promise<string>;
  profilesCreate(dataDir: string, inputJson: string): Promise<string>;
  profilesRename(dataDir: string, slug: string, name: string): Promise<string>;
  profilesDelete(dataDir: string, slug: string): Promise<string>;
  profilesSaveLayout(dataDir: string, layoutJson: string): Promise<string>;
  profilesExport(dataDir: string, slug: string, destPath: string): Promise<string>;
  profilesImport(dataDir: string, srcPath: string): Promise<string>;
  profilesActiveFolder(dataDir: string): Promise<string>;
  profilesSaveButton(dataDir: string, inputJson: string): Promise<string>;
  profilesDeleteButton(dataDir: string, id: string): Promise<string>;
  profilesSaveBar(dataDir: string, inputJson: string): Promise<string>;
}

export function registerProfiles(
  handle: DesktopHandle,
  native: ProfilesNative,
  dataDir: string,
  openPath: (folder: string) => Promise<string>,
  dialogs: ProfileDialogs,
  isShuttingDown: () => boolean,
): void {
  let dialogOpen = false;

  function windowReady(window: BrowserWindow, frame: unknown): boolean {
    return !isShuttingDown() && !window.isDestroyed() && !window.webContents.isDestroyed() &&
      window.webContents.mainFrame === frame;
  }

  handle(profilesRequests.profilesSnapshot, async () =>
    parseProfilesSnapshot(JSON.parse(await native.profilesSnapshot(dataDir))));
  handle(profilesRequests.profilesSwitch, async (_window, slug) =>
    parseProfilesSnapshot(JSON.parse(await native.profilesSwitch(dataDir, slug))));
  handle(profilesRequests.profilesCreate, async (_window, input) =>
    parseProfileCreateResult(JSON.parse(await native.profilesCreate(dataDir, JSON.stringify(input)))));
  handle(profilesRequests.profilesRename, async (_window, slug, name) =>
    parseProfilesSnapshot(JSON.parse(await native.profilesRename(dataDir, slug, name))));
  handle(profilesRequests.profilesDelete, async (_window, slug) =>
    parseProfilesSnapshot(JSON.parse(await native.profilesDelete(dataDir, slug))));
  handle(profilesRequests.profilesSaveLayout, async (_window, layout) =>
    parseProfilesSnapshot(JSON.parse(await native.profilesSaveLayout(dataDir, JSON.stringify(layout)))));
  handle(profilesRequests.profilesSaveButton, async (_window, input) =>
    parseProfilesSnapshot(JSON.parse(await native.profilesSaveButton(dataDir, JSON.stringify(input)))));
  handle(profilesRequests.profilesDeleteButton, async (_window, id) =>
    parseProfilesSnapshot(JSON.parse(await native.profilesDeleteButton(dataDir, id))));
  handle(profilesRequests.profilesSaveBar, async (_window, input) =>
    parseProfilesSnapshot(JSON.parse(await native.profilesSaveBar(dataDir, JSON.stringify(input)))));

  handle(profilesRequests.profilesOpenFolder, async () => {
    const folder = await native.profilesActiveFolder(dataDir);
    const failure = await openPath(folder);
    if (failure) throw new Error(`Could not open the profile folder: ${failure}`);
  });

  handle(profilesRequests.profilesExport, async (window, slug) => {
    if (dialogOpen) throw new Error('A profile file dialog is already open');
    dialogOpen = true;
    try {
      const frame = window.webContents.mainFrame;
      const {canceled, filePath} = await dialogs.showSaveDialog(window, {
        title: 'Export profile',
        defaultPath: `${slug}.omgui-profile`,
        filters: [
          {name: 'OMGUI Profile archives', extensions: ['omgui-profile']},
          {name: 'All files', extensions: ['*']},
        ],
      });
      if (canceled || !filePath || !windowReady(window, frame)) return null;
      return parseProfileExportResult(JSON.parse(await native.profilesExport(dataDir, slug, filePath)));
    } finally {
      dialogOpen = false;
    }
  });

  handle(profilesRequests.profilesImport, async (window) => {
    if (dialogOpen) throw new Error('A profile file dialog is already open');
    dialogOpen = true;
    try {
      const frame = window.webContents.mainFrame;
      const {canceled, filePaths: [filePath]} = await dialogs.showOpenDialog(window, {
        title: 'Import profile',
        properties: ['openFile'],
        filters: [
          {name: 'OMGUI Profile archives', extensions: ['omgui-profile']},
          {name: 'All files', extensions: ['*']},
        ],
      });
      if (canceled || !filePath || !windowReady(window, frame)) return null;
      return parseProfileImportResult(JSON.parse(await native.profilesImport(dataDir, filePath)));
    } finally {
      dialogOpen = false;
    }
  });
}
