import type {BrowserWindow} from 'electron';
import {
  CHOSEN_FOLDER, parseFolderFileText, parsePeersFork, parsePeersScan, parsePeersSnapshot, parseRemoteTranscript, peersRequests as requests,
} from '../shared/peers';
import type {DesktopHandle} from './feature-host';

export interface PeersNative {
  peersSnapshot(dataDir: string): Promise<string>;
  peersCheckPresence(dataDir: string): Promise<string>;
  peersRestartNode(dataDir: string): Promise<string>;
  peersAddPeer(dataDir: string, key: string, address: string): Promise<string>;
  peersAddNearby(dataDir: string, key: string): Promise<string>;
  peersRenamePeer(dataDir: string, key: string, name: string): Promise<string>;
  peersRemovePeer(dataDir: string, key: string): Promise<string>;
  peersIssueGrant(dataDir: string, input: string, chosenFolder?: string | null): Promise<string>;
  peersRenewGrant(dataDir: string, grant: string): Promise<string>;
  peersRevokeGrant(dataDir: string, grant: string): Promise<string>;
  peersScanTailnet(dataDir: string): Promise<string>;
  peersSetTailscaleMode(dataDir: string, mode: string): Promise<string>;
  peersSaveTailscaleSettings(dataDir: string, hostname: string, sshRouting: boolean): Promise<string>;
  peersSubmitTailscaleAuthKey(dataDir: string, authKey: string): Promise<string>;
  peersTailscaleLogout(dataDir: string): Promise<string>;
  peersTailscaleAuthUrl(dataDir: string): Promise<string | null | undefined>;
  peersOpenFolder(dataDir: string, peer: string, folder: string): Promise<string>;
  peersListFolder(dataDir: string, path: string): Promise<string>;
  peersOpenFolderFile(dataDir: string, path: string): Promise<string>;
  peersFolderFileText(dataDir: string, path: string): Promise<string | null | undefined>;
  peersSaveFolderFile(dataDir: string, path: string, content: string): Promise<string>;
  peersCloseFolderFile(dataDir: string): Promise<string>;
  peersCloseScreen(dataDir: string): Promise<string>;
  peersOpenRemoteSession(dataDir: string, peer: string, session: string): Promise<string>;
  peersRemoteTranscript(dataDir: string): Promise<string>;
  peersSendRemotePrompt(dataDir: string, text: string): Promise<void>;
  peersAnswerRemoteDecision(dataDir: string, decision: string, values: string[], reason: string): Promise<void>;
  peersForkRemoteSession(dataDir: string, peer: string, session: string): Promise<string>;
}

export const PEERS_NATIVE_EXPORTS = [
  'peersSnapshot', 'peersCheckPresence', 'peersRestartNode', 'peersAddPeer', 'peersAddNearby', 'peersRenamePeer', 'peersRemovePeer',
  'peersIssueGrant', 'peersRenewGrant', 'peersRevokeGrant', 'peersScanTailnet', 'peersSetTailscaleMode', 'peersSaveTailscaleSettings',
  'peersSubmitTailscaleAuthKey', 'peersTailscaleLogout', 'peersTailscaleAuthUrl', 'peersOpenFolder', 'peersListFolder',
  'peersOpenFolderFile', 'peersFolderFileText', 'peersSaveFolderFile', 'peersCloseFolderFile', 'peersCloseScreen',
  'peersOpenRemoteSession', 'peersRemoteTranscript', 'peersSendRemotePrompt', 'peersAnswerRemoteDecision', 'peersForkRemoteSession',
] as const satisfies readonly (keyof PeersNative)[];

export interface PeersHostDeps {
  /** A native folder dialog; resolves to an absolute folder or null when cancelled. */
  chooseFolder(window: BrowserWindow): Promise<string | null>;
  openExternal(url: string): Promise<void>;
  writeClipboard(text: string): void;
}

/** Only an https login link from the node is opened or copied, never one from the renderer. */
export function tailscaleLoginUrl(url: string | null | undefined): string {
  if (!url) throw new Error('Tailscale has no sign-in link right now. Refresh and try again.');
  let parsed: URL;
  try { parsed = new URL(url); }
  catch { throw new Error('Tailscale returned an invalid sign-in link.'); }
  if (parsed.protocol !== 'https:') throw new Error('Tailscale returned an invalid sign-in link.');
  return parsed.href;
}

export function registerPeers(handle: DesktopHandle, native: PeersNative, dataDir: string, deps: PeersHostDeps): void {
  // The folder the user picked in the host dialog; a grant may only share that folder.
  const chosenFolders = new WeakMap<BrowserWindow, string>();
  const snapshot = async (json: Promise<string>) => parsePeersSnapshot(await json);

  handle(requests.peersSnapshot, () => snapshot(native.peersSnapshot(dataDir)));
  handle(requests.peersCheckPresence, () => snapshot(native.peersCheckPresence(dataDir)));
  handle(requests.peersRestartNode, () => snapshot(native.peersRestartNode(dataDir)));
  handle(requests.peersAddPeer, (_window, key, address) => snapshot(native.peersAddPeer(dataDir, key, address)));
  handle(requests.peersAddNearby, (_window, key) => snapshot(native.peersAddNearby(dataDir, key)));
  handle(requests.peersRenamePeer, (_window, key, name) => snapshot(native.peersRenamePeer(dataDir, key, name)));
  handle(requests.peersRemovePeer, (_window, key) => snapshot(native.peersRemovePeer(dataDir, key)));
  handle(requests.peersCopyKey, async (_window, key) => { deps.writeClipboard(key); });
  handle(requests.peersChooseFolder, async window => {
    const folder = await deps.chooseFolder(window);
    if (folder) chosenFolders.set(window, folder);
    return folder;
  });
  handle(requests.peersIssueGrant, async (window, grant) => {
    const folder = grant.resource === CHOSEN_FOLDER ? chosenFolders.get(window) : undefined;
    if (grant.resource === CHOSEN_FOLDER && !folder) throw new Error('Choose a folder to share first.');
    return snapshot(native.peersIssueGrant(dataDir, JSON.stringify(grant), folder ?? null));
  });
  handle(requests.peersRenewGrant, (_window, id) => snapshot(native.peersRenewGrant(dataDir, id)));
  handle(requests.peersRevokeGrant, (_window, id) => snapshot(native.peersRevokeGrant(dataDir, id)));
  handle(requests.peersScanTailnet, async () => parsePeersScan(await native.peersScanTailnet(dataDir)));
  handle(requests.peersSetTailscaleMode, (_window, mode) => snapshot(native.peersSetTailscaleMode(dataDir, mode)));
  handle(requests.peersSaveTailscaleSettings, (_window, hostname, sshRouting) =>
    snapshot(native.peersSaveTailscaleSettings(dataDir, hostname, sshRouting)));
  handle(requests.peersSubmitTailscaleAuthKey, (_window, authKey) => snapshot(native.peersSubmitTailscaleAuthKey(dataDir, authKey)));
  handle(requests.peersTailscaleLogout, () => snapshot(native.peersTailscaleLogout(dataDir)));
  handle(requests.peersOpenTailscaleLogin, async () => {
    const url = tailscaleLoginUrl(await native.peersTailscaleAuthUrl(dataDir));
    try { await deps.openExternal(url); }
    catch { throw new Error('The browser did not open; copy the sign-in link instead.'); }
  });
  handle(requests.peersCopyTailscaleLogin, async () => {
    deps.writeClipboard(tailscaleLoginUrl(await native.peersTailscaleAuthUrl(dataDir)));
  });
  handle(requests.peersOpenFolder, (_window, peer, folder) => snapshot(native.peersOpenFolder(dataDir, peer, folder)));
  handle(requests.peersListFolder, (_window, path) => snapshot(native.peersListFolder(dataDir, path)));
  handle(requests.peersOpenFolderFile, (_window, path) => snapshot(native.peersOpenFolderFile(dataDir, path)));
  handle(requests.peersFolderFileText, async (_window, path) => parseFolderFileText(await native.peersFolderFileText(dataDir, path)));
  handle(requests.peersSaveFolderFile, (_window, path, content) => snapshot(native.peersSaveFolderFile(dataDir, path, content)));
  handle(requests.peersCloseFolderFile, () => snapshot(native.peersCloseFolderFile(dataDir)));
  handle(requests.peersCloseScreen, () => snapshot(native.peersCloseScreen(dataDir)));
  handle(requests.peersOpenRemoteSession, (_window, peer, session) => snapshot(native.peersOpenRemoteSession(dataDir, peer, session)));
  handle(requests.peersRemoteTranscript, async () => parseRemoteTranscript(await native.peersRemoteTranscript(dataDir)));
  handle(requests.peersSendRemotePrompt, (_window, text) => native.peersSendRemotePrompt(dataDir, text));
  handle(requests.peersAnswerRemoteDecision, (_window, decision, values, reason) =>
    native.peersAnswerRemoteDecision(dataDir, decision, values, reason));
  handle(requests.peersForkRemoteSession, async (_window, peer, session) =>
    parsePeersFork(await native.peersForkRemoteSession(dataDir, peer, session)));
}
