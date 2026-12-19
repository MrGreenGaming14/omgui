import {randomUUID} from 'node:crypto';
import type {BrowserWindow} from 'electron';
import {CHOSEN_FOLDER, parseFolderFileText, parsePeersFork, parsePeersScan, parsePeersSnapshot} from '../shared/peers';
import {parseTranscript} from '../../transcript/shared/api';
import {peersRequests as requests} from '../shared/wiring';
import type {ClientHandle, DesktopHandle} from '../../../app/host/api';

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
  peersListFolder(dataDir: string, screen: string, path: string): Promise<string>;
  peersOpenFolderFile(dataDir: string, screen: string, path: string): Promise<string>;
  peersFolderFileText(dataDir: string, screen: string, path: string): Promise<string | null | undefined>;
  peersSaveFolderFile(dataDir: string, screen: string, path: string, content: string): Promise<string>;
  peersCloseFolderFile(dataDir: string, screen: string): Promise<string>;
  peersCloseScreen(dataDir: string, screen: string): Promise<string>;
  peersOpenRemoteSession(dataDir: string, peer: string, session: string): Promise<string>;
  peersRemoteTranscript(dataDir: string, screen: string): Promise<string>;
  peersSendRemotePrompt(dataDir: string, screen: string, text: string): Promise<void>;
  peersAnswerRemoteDecision(dataDir: string, screen: string, decision: string, values: string[], reason: string): Promise<void>;
  peersForkRemoteSession(dataDir: string, peer: string, session: string): Promise<string>;
}

export const PEERS_NATIVE_EXPORTS = [
  'peersSnapshot', 'peersCheckPresence', 'peersRestartNode', 'peersAddPeer', 'peersAddNearby', 'peersRenamePeer', 'peersRemovePeer',
  'peersIssueGrant', 'peersRenewGrant', 'peersRevokeGrant', 'peersScanTailnet', 'peersSetTailscaleMode', 'peersSaveTailscaleSettings',
  'peersSubmitTailscaleAuthKey', 'peersTailscaleLogout', 'peersTailscaleAuthUrl', 'peersOpenFolder', 'peersListFolder',
  'peersOpenFolderFile', 'peersFolderFileText', 'peersSaveFolderFile', 'peersCloseFolderFile', 'peersCloseScreen',
  'peersOpenRemoteSession', 'peersRemoteTranscript', 'peersSendRemotePrompt', 'peersAnswerRemoteDecision', 'peersForkRemoteSession',
] as const satisfies readonly (keyof PeersNative)[];

interface PeersHostDeps {
  chooseFolder(window: BrowserWindow): Promise<string | null>;
  openExternal(url: string): Promise<void>;
  writeClipboard(text: string): void;
}

export function tailscaleLoginUrl(url: string | null | undefined): string {
  if (!url) throw new Error('Tailscale has no sign-in link right now. Refresh and try again.');
  let parsed: URL;
  try { parsed = new URL(url); }
  catch { throw new Error('Tailscale returned an invalid sign-in link.'); }
  if (parsed.protocol !== 'https:') throw new Error('Tailscale returned an invalid sign-in link.');
  return parsed.href;
}

const PICKER_TTL_MS = 10 * 60_000;
type PickerResult = {window: BrowserWindow; path: string; expires: number};

export function registerPeers(handle: DesktopHandle, client: ClientHandle, native: PeersNative, dataDir: string, deps: PeersHostDeps) {
  const pickers = new Map<string, PickerResult>();
  let active: {owner: object; id?: string} | undefined;
  let opening = false;
  async function snapshot(owner: object, json: Promise<string>) {
    const lease = active;
    const id = lease?.id;
    const result = parsePeersSnapshot(await json);
    if (result.screen.kind === 'panel' && id && lease === active && active?.id === id && !opening) active = undefined;
    if (result.screen.kind !== 'panel' && (active?.owner !== owner || active.id !== result.screen.id)) {
      result.screen = {kind: 'panel'};
    }
    return result;
  }
  async function open(owner: object, start: () => Promise<string>) {
    if (opening || (active && active.owner !== owner)) throw new Error('A peer screen is already open.');
    const lease = active ??= {owner};
    opening = true;
    try {
      const result = parsePeersSnapshot(await start());
      if (result.screen.kind === 'panel') {
        delete lease.id;
      } else if (active !== lease) {
        await native.peersCloseScreen(dataDir, result.screen.id);
        throw new Error('This peer screen is closed.');
      } else lease.id = result.screen.id;
      return result;
    } finally {
      opening = false;
      if (!lease.id && active === lease) active = undefined;
    }
  }
  function owned(owner: object, id: string) {
    if (active?.owner !== owner || active.id !== id) throw new Error('This peer screen is closed.');
    return id;
  }

  client(requests.peersSnapshot, owner => snapshot(owner, native.peersSnapshot(dataDir)));
  client(requests.peersCheckPresence, owner => snapshot(owner, native.peersCheckPresence(dataDir)));
  handle(requests.peersRestartNode, owner => snapshot(owner, native.peersRestartNode(dataDir)));
  handle(requests.peersAddPeer, (owner, key, address) => snapshot(owner, native.peersAddPeer(dataDir, key, address)));
  handle(requests.peersAddNearby, (owner, key) => snapshot(owner, native.peersAddNearby(dataDir, key)));
  handle(requests.peersRenamePeer, (owner, key, name) => snapshot(owner, native.peersRenamePeer(dataDir, key, name)));
  handle(requests.peersRemovePeer, (owner, key) => snapshot(owner, native.peersRemovePeer(dataDir, key)));
  handle(requests.peersCopyKey, async (_window, key) => { deps.writeClipboard(key); });
  handle(requests.peersChooseFolder, async window => {
    const folder = await deps.chooseFolder(window);
    if (!folder) return null;
    const now = Date.now();
    for (const [token, pick] of pickers) if (pick.window === window || pick.expires <= now) pickers.delete(token);
    const token = `pick-${randomUUID()}`;
    pickers.set(token, {window, path: folder, expires: now + PICKER_TTL_MS});
    return {token, folder};
  });
  handle(requests.peersIssueGrant, async (window, grant) => {
    const picked = pickers.get(grant.resource);
    if (!picked) {
      if (grant.resource === CHOSEN_FOLDER || grant.resource.startsWith('pick-')) throw new Error('Choose a folder to share first.');
      return snapshot(window, native.peersIssueGrant(dataDir, JSON.stringify(grant), null));
    }
    pickers.delete(grant.resource);
    if (picked.window !== window || picked.expires <= Date.now()) throw new Error('Choose a folder to share first.');
    const input = {...grant, resource: CHOSEN_FOLDER};
    return snapshot(window, native.peersIssueGrant(dataDir, JSON.stringify(input), picked.path));
  });
  handle(requests.peersRenewGrant, (owner, id) => snapshot(owner, native.peersRenewGrant(dataDir, id)));
  handle(requests.peersRevokeGrant, (owner, id) => snapshot(owner, native.peersRevokeGrant(dataDir, id)));
  handle(requests.peersScanTailnet, async () => parsePeersScan(await native.peersScanTailnet(dataDir)));
  handle(requests.peersSetTailscaleMode, (owner, mode) => snapshot(owner, native.peersSetTailscaleMode(dataDir, mode)));
  handle(requests.peersSaveTailscaleSettings, (owner, hostname, sshRouting) =>
    snapshot(owner, native.peersSaveTailscaleSettings(dataDir, hostname, sshRouting)));
  handle(requests.peersSubmitTailscaleAuthKey, (owner, authKey) => snapshot(owner, native.peersSubmitTailscaleAuthKey(dataDir, authKey)));
  handle(requests.peersTailscaleLogout, owner => snapshot(owner, native.peersTailscaleLogout(dataDir)));
  handle(requests.peersOpenTailscaleLogin, async () => {
    const url = tailscaleLoginUrl(await native.peersTailscaleAuthUrl(dataDir));
    try { await deps.openExternal(url); }
    catch { throw new Error('The browser did not open; copy the sign-in link instead.'); }
  });
  handle(requests.peersCopyTailscaleLogin, async () => {
    deps.writeClipboard(tailscaleLoginUrl(await native.peersTailscaleAuthUrl(dataDir)));
  });
  client(requests.peersOpenFolder, (owner, peer, folder) => open(owner, () => native.peersOpenFolder(dataDir, peer, folder)));
  client(requests.peersOpenRemoteSession, (owner, peer, session) => open(owner, () => native.peersOpenRemoteSession(dataDir, peer, session)));
  client(requests.peersListFolder, (owner, screen, path) => snapshot(owner, native.peersListFolder(dataDir, owned(owner, screen), path)));
  client(requests.peersOpenFolderFile, (owner, screen, path) => snapshot(owner, native.peersOpenFolderFile(dataDir, owned(owner, screen), path)));
  client(requests.peersFolderFileText, async (owner, screen, path) => parseFolderFileText(await native.peersFolderFileText(dataDir, owned(owner, screen), path)));
  client(requests.peersSaveFolderFile, (owner, screen, path, content) => snapshot(owner, native.peersSaveFolderFile(dataDir, owned(owner, screen), path, content)));
  client(requests.peersCloseFolderFile, (owner, screen) => snapshot(owner, native.peersCloseFolderFile(dataDir, owned(owner, screen))));
  client(requests.peersCloseScreen, (owner, screen) => snapshot(owner, native.peersCloseScreen(dataDir, owned(owner, screen))));
  client(requests.peersRemoteTranscript, async (owner, screen) => parseTranscript(await native.peersRemoteTranscript(dataDir, owned(owner, screen))));
  client(requests.peersSendRemotePrompt, (owner, screen, text) => native.peersSendRemotePrompt(dataDir, owned(owner, screen), text));
  client(requests.peersAnswerRemoteDecision, (owner, screen, decision, values, reason) =>
    native.peersAnswerRemoteDecision(dataDir, owned(owner, screen), decision, values, reason));
  handle(requests.peersForkRemoteSession, async (_window, peer, session) =>
    parsePeersFork(await native.peersForkRemoteSession(dataDir, peer, session)));
  return (owner: object) => {
    if (active?.owner !== owner) return;
    const {id} = active;
    active = undefined;
    if (id) void native.peersCloseScreen(dataDir, id).catch(error => console.warn('Closing peer screen failed:', error));
  };
}
