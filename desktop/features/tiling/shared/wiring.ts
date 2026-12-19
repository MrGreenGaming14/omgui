import {DETACHED_DOCUMENT_RESOURCE_TYPES, type LayoutState} from './api';
import {readLayout} from './layout';

const peerActions = [
  'peersChooseFolder', 'peersIssueGrant', 'peersRenewGrant', 'peersRevokeGrant', 'peersRemovePeer',
  'peersCopyKey', 'peersSubmitTailscaleAuthKey', 'peersTailscaleLogout', 'peersOpenTailscaleLogin',
  'peersCopyTailscaleLogin', 'peersSaveFolderFile', 'peersSendRemotePrompt', 'peersAnswerRemoteDecision',
] as const;

const jamActions = ['jamLibrary', 'jamReview'] as const;

const DETACHED_TILE_GESTURE_ACTIONS = {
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

export const DETACHED_DOCUMENT_URL = 'about:blank';

export function isDetachedDocumentResourceType(resourceType: string): resourceType is (typeof DETACHED_DOCUMENT_RESOURCE_TYPES)[number] {
  return (DETACHED_DOCUMENT_RESOURCE_TYPES as readonly string[]).includes(resourceType);
}

export function parseLayout(raw: unknown): LayoutState | null {
  return readLayout(raw, false);
}
