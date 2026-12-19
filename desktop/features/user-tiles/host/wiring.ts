import type {BrowserWindow, Dialog, WebContents, WebFrameMain} from 'electron';
import {parseUserTileInstance} from '../shared/api';
import type {DesktopHandle} from '../../../app/host/api';
import {userTilesRequests, parseUserTileReview, parseUserTiles} from '../shared/wiring';

export interface UserTilesNative {
  userTiles(dataDir: string, revision: string | null): Promise<string | null | undefined>;
  saveUserTile(dataDir: string, definitionJson: string): Promise<void>;
  grantUserTile(dataDir: string, id: string, allow: boolean, reviewedJson?: string): Promise<string | undefined>;
  userTileState(dataDir: string, instance: string, revision: string, session: string | null): Promise<string>;
  persistUserTile(dataDir: string, instance: string, revision: string, value: string): Promise<void>;
}

export function registerUserTiles(handle: DesktopHandle, native: UserTilesNative, dataDir: string, dialog: Dialog,
  closing: () => boolean, checkFrame: (window: BrowserWindow, frame: WebFrameMain) => void) {
  handle(userTilesRequests.userTiles, async (_window, revision) => {
    const catalog = await native.userTiles(dataDir, revision);
    return catalog == null ? null : parseUserTiles(catalog);
  });
  handle(userTilesRequests.saveUserTile, (_window, definition) => native.saveUserTile(dataDir, JSON.stringify(definition)));
  handle(userTilesRequests.userTileState, async (_window, instance, revision, session) =>
    JSON.parse(await native.userTileState(dataDir, instance, revision, session)));
  handle(userTilesRequests.persistUserTile, (_window, instance, revision, value) =>
    native.persistUserTile(dataDir, instance, revision, value));

  let reviewingUserTile = false;
  handle(userTilesRequests.grantUserTile, async (window, id, allow) => {
    if (!allow) { await native.grantUserTile(dataDir, id, false); return; }
    if (reviewingUserTile) throw new Error("A user tile permission is already being reviewed");
    reviewingUserTile = true;
    try {
      const frame = window.webContents.mainFrame;
      const reviewed = await native.grantUserTile(dataDir, id, true);
      if (!reviewed) throw new Error("Missing user tile review");
      const definition = parseUserTileReview(reviewed);
      if (definition.id !== id || !definition.sessionRead) {
        throw new Error("This user tile does not request session transcript access");
      }
      if (definition.granted || closing() || window.isDestroyed()) return;
      checkFrame(window, frame);

      const title = definition.title.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, " ");
      const { response } = await dialog.showMessageBox(window, {
        type: "warning",
        title: "Allow session transcript access?",
        message: `Allow “${title}” (${id}) to read the selected session’s transcript?`,
        detail: "This read-only permission applies to the current script. Changing the script requires a new grant.",
        buttons: ["Cancel", "Allow"],
        defaultId: 0,
        cancelId: 0,
        noLink: true,
      });
      if (response !== 1 || closing() || window.isDestroyed()) return;
      checkFrame(window, frame);
      await native.grantUserTile(dataDir, id, true, reviewed);
    } finally {
      reviewingUserTile = false;
    }
  });
}

export function trackDetachedUserTiles(contents: WebContents) {
  let count = 0;
  return (tile: string, child: BrowserWindow) => {
    if (!parseUserTileInstance(tile)) return;
    if (++count === 1) contents.setBackgroundThrottling(false);
    child.once('closed', () => {
      if (--count === 0 && !contents.isDestroyed()) contents.setBackgroundThrottling(true);
    });
  };
}
