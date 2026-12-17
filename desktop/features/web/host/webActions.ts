import type {BrowserWindow} from 'electron';
import {features} from '../../../app/shared/features';
import {bridgeRequests, requests} from '../../../app/shared/ipc';
import type {Request} from '../../../app/shared/request';
import {parseVoiceStatus} from '../../voice/shared/voice';
import {ProjectTerminalHost} from '../../terminal/host/projectTerminal';
import type {ProjectToolsNative} from '../../projects/host/projectTools';
import type {VoiceNative} from '../../voice/host/voice';

const available = new Set<Request<unknown[]>>([
  requests.listSessions, bridgeRequests.sessionChangesSnapshot, requests.listSessionPins, requests.setSessionPinned,
  requests.listProjectPins, requests.setProjectPinned, requests.renameProject, requests.deleteProject,
  requests.renameSession, requests.moveSession, requests.deleteSession, requests.transcript, requests.renderMermaidPreview,
  requests.sentImage, requests.harnesses, requests.reconnectSession, requests.interrupt,
  requests.userTiles, requests.userTilePreview, requests.runUserTile,
  requests.probeSessionImage, requests.readSessionImage, requests.listNoteProjects,
  requests.loadProjectNote, requests.saveProjectNote,
  features.listProjects, features.projectWorkspace, features.projectOverview,
  features.saveProjectSettings, features.setProjectSessionIncluded,
  features.listProjectFiles, features.readProjectFile, features.searchProjectFiles, features.projectDiff,
  features.sessionActivity, features.sessionAgentTranscript, features.sessionAgentTranscriptPreview, features.sessionAgentDetach,
  features.sessionJobStop, features.sessionTree, features.sessionTreeFork, features.sessionTreeRewind, features.sessionBtw,
  features.sessionBtwAsk, features.sessionBtwCancel, features.sessionControls, features.sessionControlsSet,
  features.harnessesOverview, features.harnessesSetDefault, features.usageReport, features.sessionUsage,
  features.preferencesSettings, features.preferencesTools,
  features.preferencesDocuments, features.preferencesReadDocument, features.preferencesModelRoles,
  features.preferencesEditModelRole, features.profilesSnapshot, features.themeEdit, features.accountsList,
  features.modelsCatalog, features.modelsSettings, features.modelsSettingsStamp,
  features.agentDefinitions, features.agentDefinitionChoices, features.workflowDefinitions,
  features.jamLibrary, features.jamReviews, features.jamSnapshot, features.jamAction,
  features.surfacesSnapshot, features.surfacesOpenUrl, features.surfacesConnect,
  features.surfacesOpenAvailable, features.surfacesClose, features.surfacesSetCapture, features.surfacesFrame,
  features.surfacesRelease, features.surfacesInput, features.surfacesDocument, features.surfacesPage,
  features.surfacesPreview, features.surfacesOpenSessionFile,
  features.processManagerSnapshot, features.toolsSnapshot, features.toolsAudit, features.toolsPlugins, features.toolsPluginDetails,
  features.sandboxSnapshot, features.sandboxRunDetail, features.updatesOverview, features.voiceAvailable,
  features.peersSnapshot, features.peersCheckPresence, features.peersOpenFolder, features.peersListFolder,
  features.peersOpenFolderFile, features.peersFolderFileText, features.peersSaveFolderFile, features.peersCloseFolderFile,
  features.peersCloseScreen, features.peersOpenRemoteSession, features.peersRemoteTranscript, features.peersSendRemotePrompt,
  features.peersAnswerRemoteDecision, features.peersForkRemoteSession, features.remoteShellState, features.remoteShellOpen,
  features.remoteShellRead, features.remoteShellSubmit, features.remoteShellKey, features.remoteShellClose,
]);

const confirmation = new Map<Request<unknown[]>, (args: unknown[]) => boolean>();
function desktopConfirmation<A extends unknown[]>(request: Request<A>, needed: (...args: A) => boolean) {
  confirmation.set(request, args => needed(...args as A));
}
desktopConfirmation(features.preferencesEditRule, (_, edit) => edit.text === null);
desktopConfirmation(features.preferencesEditSetting, change =>
  change.kind === 'appRules' && change.harness === 'antigravity' && change.value);
desktopConfirmation(features.modelsEdit, (_, change) => change.kind === 'removeCustomProvider');
desktopConfirmation(features.agentDefinitionEdit, (_, change) =>
  change.kind === 'delete' || (change.kind === 'save' && change.replace !== null));
desktopConfirmation(features.workflowEdit, (_, change) => change.kind === 'delete');
desktopConfirmation(features.surfacesInput, (_, uri, _input) => uri.startsWith('surface://docker/'));

interface DecisionNative {
  answer(dataDir: string, id: string, decision: string, values: string[], reason: string, local: boolean): Promise<void>;
}

export function webActions(native: ProjectToolsNative & VoiceNative & DecisionNative, dataDir: string, window: () => BrowserWindow,
  confirmShell: (folder: string, signal: AbortSignal) => Promise<boolean>) {
  const handlers = new Map<string, (client: object, args: unknown[]) => Promise<unknown>>();
  function register<A extends unknown[]>(request: Request<A>, run: (client: object, ...args: A) => Promise<unknown>) {
    handlers.set(request.channel, (client, args) => run(client, ...request.parse(args)));
  }
  register(requests.answer, (_client, id, decision, values, reason) => native.answer(dataDir, id, decision, values, reason, false));
  const terminals = new WeakMap<object, ProjectTerminalHost>();
  function terminal(client: object) {
    const host = terminals.get(client);
    if (!host) throw new Error('Terminal is not open.');
    return host;
  }
  register(features.terminalStart, async (client, session, handle) => {
    const host = terminals.get(client) ?? new ProjectTerminalHost();
    terminals.set(client, host);
    return host.start(0, session, handle, () => native.sessionProjectRoot(dataDir, session), confirmShell);
  });
  register(features.terminalRead, async (client, ...args) => terminal(client).read(0, ...args));
  register(features.terminalSubmit, (client, ...args) => terminal(client).submit(0, ...args));
  register(features.terminalStop, async (client, ...args) => terminal(client).stop(0, ...args));

  const voices = new WeakMap<object, {session: string; token: string; ready: Promise<void>}>();
  register(features.voiceStart, async (client, session, token, offer?: string) => {
    if (!offer) throw new Error('Live voice in a browser requires a WebRTC connection.');
    if (voices.has(client)) throw new Error('Live voice is already in use.');
    const ready = native.voiceStart(dataDir, session, token, offer);
    voices.set(client, {session, token, ready});
    try { await ready; } catch (error) { voices.delete(client); throw error; }
  });
  function voice(client: object, session: string, token: string) {
    const capture = voices.get(client);
    if (!capture || capture.session !== session || capture.token !== token) throw new Error('Live voice has ended.');
    return capture.ready;
  }
  register(features.voiceStatus, async (client, session, token) => {
    await voice(client, session, token);
    const status = parseVoiceStatus(await native.voiceStatus(dataDir, session, token));
    if (!status || status.phase === 'ended') voices.delete(client);
    return status;
  });
  register(features.voiceMute, async (client, session, token, muted) => {
    await voice(client, session, token);
    return native.voiceMute(dataDir, session, token, muted);
  });
  register(features.voiceStop, async (client, session, token) => {
    await voice(client, session, token);
    voices.delete(client);
    return parseVoiceStatus(await native.voiceStop(dataDir, session, token));
  });
  return {
    register,
    share<A extends unknown[]>(request: Request<A>, run: (window: BrowserWindow, ...args: A) => Promise<unknown>) {
      const needsConfirmation = confirmation.get(request);
      if (!needsConfirmation && !available.has(request)) return;
      register(request, (_client, ...args) => {
        if (needsConfirmation?.(args)) throw new Error('Make this change on the desktop computer to confirm it.');
        return run(window(), ...args);
      });
    },
    async invoke(client: object, channel: string, args: unknown[]) {
      const handler = handlers.get(channel);
      if (!handler) throw new Error('This action requires the desktop app.');
      return handler(client, args);
    },
    release(client: object) {
      terminals.get(client)?.closeWindow(0);
      terminals.delete(client);
      const capture = voices.get(client);
      voices.delete(client);
      if (capture) void capture.ready.then(() => native.voiceStop(dataDir, capture.session, capture.token)).catch(() => {});
    },
  };
}
