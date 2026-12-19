import type {Transcript} from '../../transcript/shared/api';

type Tone = 'ok' | 'warn' | 'danger' | 'faint';
export interface StatusLine { text: string; tone: Tone }
export type TailscaleMode = 'off' | 'system' | 'builtin';
type BuiltinState = 'stopped' | 'starting' | 'needs_login' | 'running' | 'error';
export type Permission = 'view' | 'suggest' | 'drive' | 'fork';
type Relation = 'current' | 'behind' | 'ahead' | 'version unknown';

export type PeersNode =
  | {running: false; startError: string | null; notice: string | null}
  | {
      running: true; startError: string | null; notice: string | null;
      key: string; name: string; appVersion: string; keySource: string;
      endpoint: StatusLine; lan: StatusLine; listening: boolean;
    };

export interface PeersTailscale {
  mode: TailscaleMode;
  hostname: string;
  sshRouting: boolean;
  applying: boolean;
  notice: string | null;
  systemDetected: boolean;
  ready: boolean;
  builtin: StatusLine & {state: BuiltinState; hasAuthUrl: boolean};
  system: StatusLine;
  systemOff: boolean;
}

export interface PeerRow {
  key: string; name: string; source: string; online: boolean; lastSeenMs: number | null; lastSeen: string;
  appVersion: string; relation: Relation; transport: string; protocol: string; hasAddress: boolean;
}
interface NearbyRow {
  key: string; name: string; source: string; seenMs: number; lastSeen: string; appVersion: string; relation: Relation;
}
export interface RemoteSessionRow {
  peer: string; peerName: string; id: string; title: string; harness: string; access: string;
  canDrive: boolean; canFork: boolean; online: boolean;
}
export interface SharedFolderRow { peer: string; peerName: string; path: string; canWrite: boolean; online: boolean }
export interface GrantRow {
  id: string; peer: string; peerName: string; direction: 'given' | 'received'; summary: string; reshare: boolean; ended: boolean;
}
export interface ResourceRow {
  key: string; label: string; permissions: Permission[]; initial: Permission; prompt: boolean; ssh: boolean;
}
export interface FolderEntry { name: string; dir: boolean; size: number }

export type PeersScreen =
  | {kind: 'panel'}
  | {
      kind: 'folder'; id: string; peer: string; peerName: string; folder: string; canWrite: boolean; path: string;
      entries: FolderEntry[]; file: {path: string; size: number; binary: boolean} | null;
    }
  | {
      kind: 'remote'; id: string; peer: string; peerName: string; session: string; title: string;
      canDrive: boolean; canFork: boolean; notice: string | null;
    };

export interface PeersSnapshot {
  now: number;
  node: PeersNode;
  tailscale: PeersTailscale;
  peers: PeerRow[];
  nearby: NearbyRow[];
  remoteSessions: RemoteSessionRow[];
  sharedFolders: SharedFolderRow[];
  grants: GrantRow[];
  resources: ResourceRow[];
  screen: PeersScreen;
}

export interface GrantRequest {
  peer: string;
  resource: string;
  permission: Permission;
  ttlHours: number;
  reshare: boolean;
  futureSessions: boolean;
  sshConfirmed: boolean;
}

export interface PeersApi {
  peersSnapshot(): Promise<PeersSnapshot>;
  peersCheckPresence(): Promise<PeersSnapshot>;
  peersRestartNode(): Promise<PeersSnapshot>;
  peersAddPeer(key: string, address: string): Promise<PeersSnapshot>;
  peersAddNearby(key: string): Promise<PeersSnapshot>;
  peersRenamePeer(key: string, name: string): Promise<PeersSnapshot>;
  peersRemovePeer(key: string): Promise<PeersSnapshot>;
  peersCopyKey(key: string): Promise<void>;
  peersChooseFolder(): Promise<{token: string; folder: string} | null>;
  peersIssueGrant(grant: GrantRequest): Promise<PeersSnapshot>;
  peersRenewGrant(id: string): Promise<PeersSnapshot>;
  peersRevokeGrant(id: string): Promise<PeersSnapshot>;
  peersScanTailnet(): Promise<{found: number; snapshot: PeersSnapshot}>;
  peersSetTailscaleMode(mode: TailscaleMode): Promise<PeersSnapshot>;
  peersSaveTailscaleSettings(hostname: string, sshRouting: boolean): Promise<PeersSnapshot>;
  peersSubmitTailscaleAuthKey(authKey: string): Promise<PeersSnapshot>;
  peersTailscaleLogout(): Promise<PeersSnapshot>;
  peersOpenTailscaleLogin(): Promise<void>;
  peersCopyTailscaleLogin(): Promise<void>;
  peersOpenFolder(peer: string, folder: string): Promise<PeersSnapshot>;
  peersListFolder(screen: string, path: string): Promise<PeersSnapshot>;
  peersOpenFolderFile(screen: string, path: string): Promise<PeersSnapshot>;
  peersFolderFileText(screen: string, path: string): Promise<string | null>;
  peersSaveFolderFile(screen: string, path: string, content: string): Promise<PeersSnapshot>;
  peersCloseFolderFile(screen: string): Promise<PeersSnapshot>;
  peersCloseScreen(screen: string): Promise<PeersSnapshot>;
  peersOpenRemoteSession(peer: string, session: string): Promise<PeersSnapshot>;
  peersRemoteTranscript(screen: string): Promise<Transcript>;
  peersSendRemotePrompt(screen: string, text: string): Promise<void>;
  peersAnswerRemoteDecision(screen: string, decision: string, values: string[], reason: string): Promise<void>;
  peersForkRemoteSession(peer: string, session: string): Promise<{sessionId: string; snapshot: PeersSnapshot}>;
}

const peerActions = [
  'peersChooseFolder', 'peersIssueGrant', 'peersRenewGrant', 'peersRevokeGrant', 'peersRemovePeer',
  'peersCopyKey', 'peersSubmitTailscaleAuthKey', 'peersTailscaleLogout', 'peersOpenTailscaleLogin',
  'peersCopyTailscaleLogin', 'peersSaveFolderFile', 'peersSendRemotePrompt', 'peersAnswerRemoteDecision',
] as const;

export const peerGestures = {peers: peerActions, 'screen.peers': peerActions} as const;
