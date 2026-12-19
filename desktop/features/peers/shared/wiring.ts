import {arg, MAX_KEY, parsePeerKey, parseGrantRequest, oneOf, MAX_TEXT, screenId, parseFolderPath, MAX_FILE_TEXT} from './peers';
import {requestsFor} from '../../../app/shared/request';
import type {PeersApi, GrantRequest, TailscaleMode} from './api';
import {flag, text} from '../../../app/shared/validation';

function grantId(value: unknown): string {
  const id = arg(value, 'grant id', MAX_KEY);
  if (/\s/.test(id)) throw new TypeError('Invalid grant id');
  return id;
}

const none = (): [] => [];

const request = requestsFor<PeersApi>({
  gesture: {
    peersChooseFolder: 'Choosing a folder to share requires a user gesture.',
    peersIssueGrant: 'Creating a grant requires a user gesture.',
    peersRenewGrant: 'Renewing a grant requires a user gesture.',
    peersRevokeGrant: 'Revoking a grant requires a user gesture.',
    peersRemovePeer: 'Removing a peer requires a user gesture.',
    peersCopyKey: 'Copying a peer key requires a user gesture.',
    peersSubmitTailscaleAuthKey: 'Signing in to Tailscale requires a user gesture.',
    peersTailscaleLogout: 'Signing out of Tailscale requires a user gesture.',
    peersOpenTailscaleLogin: 'Opening the Tailscale sign-in link requires a user gesture.',
    peersCopyTailscaleLogin: 'Copying the Tailscale sign-in link requires a user gesture.',
    peersSaveFolderFile: "Saving a file on a peer requires a user gesture.",
    peersSendRemotePrompt: "Prompting a peer's session requires a user gesture.",
    peersAnswerRemoteDecision: "Answering a peer's decision requires a user gesture.",
  },
});

export const peersRequests = {
  peersSnapshot: request('peersSnapshot', 0, none),
  peersCheckPresence: request('peersCheckPresence', 0, none),
  peersRestartNode: request('peersRestartNode', 0, none),
  peersAddPeer: request('peersAddPeer', 2, ([key, address]): [string, string] =>
    [parsePeerKey(key), arg(address, 'address', 512, {empty: true})]),
  peersAddNearby: request('peersAddNearby', 1, ([key]): [string] => [parsePeerKey(key)]),
  peersRenamePeer: request('peersRenamePeer', 2, ([key, name]): [string, string] =>
    [parsePeerKey(key), arg(name, 'peer name', 128, {trim: true})]),
  peersRemovePeer: request('peersRemovePeer', 1, ([key]): [string] => [parsePeerKey(key)]),
  peersCopyKey: request('peersCopyKey', 1, ([key]): [string] => [parsePeerKey(key)]),
  peersChooseFolder: request('peersChooseFolder', 0, none),
  peersIssueGrant: request('peersIssueGrant', 1, ([grant]): [GrantRequest] => [parseGrantRequest(grant)]),
  peersRenewGrant: request('peersRenewGrant', 1, ([id]): [string] => [grantId(id)]),
  peersRevokeGrant: request('peersRevokeGrant', 1, ([id]): [string] => [grantId(id)]),
  peersScanTailnet: request('peersScanTailnet', 0, none),
  peersSetTailscaleMode: request('peersSetTailscaleMode', 1, ([mode]): [TailscaleMode] =>
    [oneOf(mode, ['off', 'system', 'builtin'] as const, 'Tailscale mode')]),
  peersSaveTailscaleSettings: request('peersSaveTailscaleSettings', 2, ([hostname, sshRouting]): [string, boolean] =>
    [arg(hostname, 'Tailscale hostname', 63, {empty: true}), flag(sshRouting, 'Tailscale SSH routing')]),
  peersSubmitTailscaleAuthKey: request('peersSubmitTailscaleAuthKey', 1, ([key]): [string] =>
    [arg(key, 'Tailscale auth key', 512, {trim: true})]),
  peersTailscaleLogout: request('peersTailscaleLogout', 0, none),
  peersOpenTailscaleLogin: request('peersOpenTailscaleLogin', 0, none),
  peersCopyTailscaleLogin: request('peersCopyTailscaleLogin', 0, none),
  peersOpenFolder: request('peersOpenFolder', 2, ([peer, folder]): [string, string] =>
    [parsePeerKey(peer), arg(folder, 'shared folder', MAX_TEXT)]),
  peersListFolder: request('peersListFolder', 2, ([screen, path]): [string, string] =>
    [screenId(screen, 'folder screen'), parseFolderPath(path)]),
  peersOpenFolderFile: request('peersOpenFolderFile', 2, ([screen, path]): [string, string] =>
    [screenId(screen, 'folder screen'), parseFolderPath(path, {file: true})]),
  peersFolderFileText: request('peersFolderFileText', 2, ([screen, path]): [string, string] =>
    [screenId(screen, 'folder screen'), parseFolderPath(path, {file: true})]),
  peersSaveFolderFile: request('peersSaveFolderFile', 3, ([screen, path, content]): [string, string, string] => {
    if (typeof content !== 'string' || content.length > MAX_FILE_TEXT) throw new TypeError('Invalid file content');
    return [screenId(screen, 'folder screen'), parseFolderPath(path, {file: true}), content];
  }),
  peersCloseFolderFile: request('peersCloseFolderFile', 1, ([screen]): [string] => [screenId(screen, 'folder screen')]),
  peersCloseScreen: request('peersCloseScreen', 1, ([screen]): [string] => [screenId(screen)]),
  peersOpenRemoteSession: request('peersOpenRemoteSession', 2, ([peer, session]): [string, string] =>
    [parsePeerKey(peer), arg(session, 'remote session', 256)]),
  peersRemoteTranscript: request('peersRemoteTranscript', 1, ([screen]): [string] => [screenId(screen, 'remote screen')]),
  peersSendRemotePrompt: request('peersSendRemotePrompt', 2, ([screen, text]): [string, string] => {
    if (typeof text !== 'string' || !text.trim() || text.length > 256 * 1024) throw new TypeError('Enter a message to send');
    return [screenId(screen, 'remote screen'), text];
  }),
  peersAnswerRemoteDecision: request('peersAnswerRemoteDecision', 4, ([screen, decision, values, reason]): [string, string, string[], string] => {
    if (!Array.isArray(values) || values.length > 64) throw new TypeError('Invalid answer');
    if (typeof reason !== 'string' || reason.length > 64 * 1024) throw new TypeError('Invalid answer');
    return [screenId(screen, 'remote screen'), arg(decision, 'decision', MAX_KEY), values.map(value => text(value, 'answer', 64 * 1024)), reason];
  }),
  peersForkRemoteSession: request('peersForkRemoteSession', 2, ([peer, session]): [string, string] =>
    [parsePeerKey(peer), arg(session, 'remote session', 256)]),
};
