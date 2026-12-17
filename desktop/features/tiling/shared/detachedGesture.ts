const peerActions = [
  'peersChooseFolder', 'peersIssueGrant', 'peersRenewGrant', 'peersRevokeGrant', 'peersRemovePeer',
  'peersCopyKey', 'peersSubmitTailscaleAuthKey', 'peersTailscaleLogout', 'peersOpenTailscaleLogin',
  'peersCopyTailscaleLogin', 'peersSaveFolderFile', 'peersSendRemotePrompt', 'peersAnswerRemoteDecision',
] as const;

const jamActions = ['jamLibrary', 'jamReview'] as const;

export const DETACHED_TILE_GESTURE_ACTIONS = {
  jam: jamActions,
  'jam.graph': jamActions,
  'jam.board': jamActions,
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

export const DETACHED_GESTURE_ACTIONS: ReadonlySet<string> = new Set(
  Object.values(DETACHED_TILE_GESTURE_ACTIONS).flat(),
);

export function allowsDetachedGesture(tile: string, action: string): boolean {
  return allowlists.get(tile)?.has(action) === true;
}

export const DETACHED_GESTURE_MS = 1_500;

export interface DetachedGestureGrants {
  register(windowId: number, tile: string): void;
  nativeInput(windowId: number): void;
  blur(windowId: number): void;
  release(windowId: number): void;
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
      if (!allowsDetachedGesture(record.tile, action)) return false;
      record.until = 0;
      return true;
    },
  };
}
