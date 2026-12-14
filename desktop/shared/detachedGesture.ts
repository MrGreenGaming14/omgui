/**
 * Detached tiles are React portals rendered by the workspace renderer into a
 * separate popup document. Their event handlers therefore run in the opener's
 * JavaScript realm, so a genuine click inside the popup never activates the
 * opener's `navigator.userActivation`. Electron still reports the raw input on
 * the popup's own WebContents, so main lends a short, single-use gesture that
 * the preload borrows only for actions owned by the focused popup's tile.
 */

const peerActions = [
  'peersChooseFolder', 'peersIssueGrant', 'peersRenewGrant', 'peersRevokeGrant', 'peersRemovePeer',
  'peersCopyKey', 'peersSubmitTailscaleAuthKey', 'peersTailscaleLogout', 'peersOpenTailscaleLogin',
  'peersCopyTailscaleLogin', 'peersSaveFolderFile', 'peersSendRemotePrompt', 'peersAnswerRemoteDecision',
] as const;

const jamActions = ['jamLibrary', 'jamReview'] as const;

/**
 * A detached tile whose actions may borrow a native-input gesture. Supporting
 * another detached tile only means adding its key and allowlisted actions.
 */
export const DETACHED_TILE_GESTURE_ACTIONS = {
  jam: jamActions,
  'jam.graph': jamActions,
  'jam.board': jamActions,
  // Profile buttons appear in the chat topbar, the composer bar and the Buttons tile.
  // Surface previews in the conversation open a session file the user chose.
  chat: ['jamReview', 'profilesPrepareButton', 'surfacesOpenSessionFile'],
  decisions: ['jamReview'],
  surfaces: [
    'surfacesOpenUrl', 'surfacesOpenFile', 'surfacesOpenSessionFile', 'surfacesConnect', 'surfacesOpenAvailable',
    'surfacesClose', 'surfacesSetCapture', 'surfacesOpenLink',
  ],
  peers: peerActions,
  'screen.peers': peerActions,
  'process-manager': ['processManagerRustTrust', 'processManagerRustRevoke'],
  'remote-shell': [
    'remoteShellOpen', 'remoteShellSubmit', 'remoteShellKey', 'remoteShellAnswerHostKey',
  ],
  tools: [
    'toolsAddServer', 'toolsImportSubmit', 'toolsServerAction', 'toolsPluginRun',
    'toolsOpenAgyMarketplace', 'toolsAnswerHostPrompt', 'toolsSaveLimits', 'sandboxSave', 'sandboxRunApply',
  ],
  sandbox: ['sandboxSave', 'sandboxRunApply'],
  profiles: [
    'profilesExport', 'profilesImport', 'profilesOpenFolder', 'profilesDelete',
  ],
  composer: ['profilesPrepareButton'],
  buttons: ['profilesPrepareButton'],
} as const;

const allowlists: ReadonlyMap<string, ReadonlySet<string>> = new Map(
  Object.entries(DETACHED_TILE_GESTURE_ACTIONS).map(([tile, actions]) => [tile, new Set<string>(actions)]),
);

/** Every action a detached tile may ever borrow a gesture for. */
export const DETACHED_GESTURE_ACTIONS: ReadonlySet<string> = new Set(
  Object.values(DETACHED_TILE_GESTURE_ACTIONS).flat(),
);

export function allowsDetachedGesture(tile: string, action: string): boolean {
  return allowlists.get(tile)?.has(action) === true;
}

/** How long native input keeps a detached popup's gesture available. */
export const DETACHED_GESTURE_MS = 1_500;

export interface DetachedGestureGrants {
  /** Track an owned popup; it starts without a gesture. */
  register(windowId: number, tile: string): void;
  /** Record raw native input delivered to that popup. */
  nativeInput(windowId: number): void;
  /** Discard a popup's gesture when it loses focus. */
  blur(windowId: number): void;
  /** Forget a popup that closed. */
  release(windowId: number): void;
  /** Spend the focused popup's gesture for one action, if it owns it. */
  authorize(focusedWindowId: number | null, action: string): boolean;
}

export function createDetachedGestureGrants(now: () => number = () => performance.now()): DetachedGestureGrants {
  const windows = new Map<number, {tile: string; until: number}>();
  return {
    register(windowId, tile) {
      windows.set(windowId, {tile, until: 0});
    },
    nativeInput(windowId) {
      const record = windows.get(windowId);
      if (record) record.until = now() + DETACHED_GESTURE_MS;
    },
    blur(windowId) {
      const record = windows.get(windowId);
      if (record) record.until = 0;
    },
    release(windowId) {
      windows.delete(windowId);
    },
    authorize(focusedWindowId, action) {
      if (focusedWindowId === null) return false;
      const record = windows.get(focusedWindowId);
      if (!record || record.until === 0 || now() >= record.until) return false;
      // The focused popup's own tile decides which actions this input may authorize.
      if (!allowsDetachedGesture(record.tile, action)) return false;
      // Single use: another call needs fresh native input.
      record.until = 0;
      return true;
    },
  };
}
