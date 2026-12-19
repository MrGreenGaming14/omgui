import type {BrowserWindow, Dialog, WebContents, WebFrameMain} from 'electron';
import {parseUserTileInstance, type UserTileCatalog, type UserTileDef} from '../shared/api';
import {grants, type WorkerBroker, type WorkerNative} from '../../extensions/host/api';
import type {DesktopHandle} from '../../../app/host/api';
import {userTilesRequests, parseUserTileReview, parseUserTiles} from '../shared/wiring';

export interface UserTilesNative extends WorkerNative {
  userTiles(dataDir: string, revision: string | null): Promise<string | null | undefined>;
  saveUserTile(dataDir: string, definitionJson: string): Promise<void>;
  grantUserTile(dataDir: string, id: string, allow: boolean, reviewedJson?: string): Promise<string | undefined>;
  userTileState(dataDir: string, instance: string, revision: string, session: string | null): Promise<string>;
  persistUserTile(dataDir: string, instance: string, revision: string, value: string): Promise<void>;
}

export function registerUserTiles(handle: DesktopHandle, native: UserTilesNative, dataDir: string, dialog: Dialog,
  closing: () => boolean, checkFrame: (window: BrowserWindow, frame: WebFrameMain) => void, workerBroker: WorkerBroker) {
  const broker = workerBroker(native, dataDir, dialog, closing, checkFrame);
  let current = new Map<string, UserTileDef>();
  // Grant changes do not necessarily touch profile.toml. Keep a distinct
  // renderer revision so every window observes the same enable/revoke event.
  let cached: UserTileCatalog | undefined;
  let nativeRevision: string | null = null;
  let generation = 0;
  let dirty = false;
  const retire = new Set<string>();
  grants.subscribe(state => {
    for (const def of current.values()) {
      if (def.manifest.id !== state.manifest.id || def.revision !== state.revision) continue;
      if (!def.extension || def.extension.enabled !== state.enabled || def.extension.granted.join(',') !== state.granted.join(',')) {
        dirty = true;
        retire.add(state.manifest.id);
      }
      break;
    }
  });
  function owner(id: string, revision: string) {
    const def = current.get(id);
    if (!def || def.revision !== revision) throw new Error('Tile extension changed');
    return def.manifest.id;
  }
  handle(userTilesRequests.userTileRpc, broker.rpc);
  handle(userTilesRequests.userTileAction, (window, instance, revision, session, cmd) =>
    broker.action(window, owner(parseUserTileInstance(instance)!.definitionId, revision), instance, revision, session, cmd));
  handle(userTilesRequests.userTilePermissions, async (window, id, revision, grant) => {
    const key = owner(id, revision);
    if (grant) await grants.requestGrant(window, key);
    else await grants.revoke(key);
    dirty = true;
  });
  async function refresh() {
    const json = await native.userTiles(dataDir, dirty ? null : nativeRevision);
    if (json == null) return;
    const catalog = parseUserTiles(json);
    dirty = false;
    for (const id of retire) {
      await native.retireUserTile(dataDir, id);
      retire.delete(id);
    }
    const next = new Map(catalog.definitions.filter(def => !def.outdated).map(def => [def.id, def]));
    for (const def of current.values()) {
      const replacement = next.get(def.id);
      if (replacement?.revision === def.revision) continue;
      grants.unregister(def.manifest.id);
      await native.retireUserTile(dataDir, def.manifest.id);
    }
    await Promise.all(Array.from(next.values(), async def => {
      def.extension = await grants.register(def.manifest, def.revision);
    }));
    current = next;
    nativeRevision = catalog.revision;
    catalog.revision = String(++generation);
    cached = catalog;
  }
  let refreshing: Promise<void> | undefined;
  handle(userTilesRequests.userTiles, async (_window, revision) => {
    refreshing ??= refresh().catch(error => { dirty = true; throw error; }).finally(() => { refreshing = undefined; });
    await refreshing;
    return !cached || cached.revision === revision ? null : cached;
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
