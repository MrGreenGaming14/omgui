import type {BrowserWindow, Dialog, WebContents, WebFrameMain} from 'electron';
import {parseUserTileInstance} from '../shared/api';
import type {DesktopHandle} from '../../../app/host/api';
import {userTilesRequests, parseTileNode, parseUserTileReview, parseUserTiles} from '../shared/wiring';

export interface UserTilesNative {
  userTiles(dataDir: string, revision: string | null): Promise<string | null | undefined>;
  userTilePreview(source: string, sessionRead: boolean): Promise<string>;
  saveUserTile(dataDir: string, definitionJson: string): Promise<void>;
  reviewUserTile(dataDir: string, id: string): Promise<string>;
  grantUserTile(dataDir: string, id: string, allow: boolean, reviewedJson?: string): Promise<void>;
  runUserTile(dataDir: string, instance: string, session: string | null, eventJson: string | null, revision: string): Promise<string>;
}

export function registerUserTiles(handle: DesktopHandle, native: UserTilesNative, dataDir: string, dialog: Dialog,
  closing: () => boolean, checkFrame: (window: BrowserWindow, frame: WebFrameMain) => void) {
  handle(userTilesRequests.userTiles, async (_window, revision) => {
    const catalog = await native.userTiles(dataDir, revision);
    return catalog == null ? null : parseUserTiles(catalog);
  });
  handle(userTilesRequests.userTilePreview, async (_window, source, sessionRead) =>
    parseTileNode(await native.userTilePreview(source, sessionRead)));
  handle(userTilesRequests.saveUserTile, (_window, definition) => native.saveUserTile(dataDir, JSON.stringify(definition)));
  handle(userTilesRequests.runUserTile, async (_window, instance, selectedSession, event, revision) =>
    parseTileNode(await native.runUserTile(dataDir, instance, selectedSession, event === null ? null : JSON.stringify(event), revision)));

  let reviewingUserTile = false;
  handle(userTilesRequests.grantUserTile, async (window, id, allow) => {
    if (!allow) return native.grantUserTile(dataDir, id, false);
    if (reviewingUserTile) throw new Error("A user tile permission is already being reviewed");
    reviewingUserTile = true;
    try {
      const frame = window.webContents.mainFrame;
      const reviewed = await native.reviewUserTile(dataDir, id);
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
