import type {BrowserWindow} from 'electron';
import type {IpcRegistry} from '../../../app/shared/features';
import type {Request} from '../../../app/shared/request';
import {parseVoiceStatus} from '../../voice/shared/api';
import type {VoiceNative} from '../../voice/host/api';

export function webActions(native: VoiceNative, dataDir: string, window: () => BrowserWindow,
  {requests, bridgeRequests}: IpcRegistry) {
  const available = new Set<Request<unknown[]>>([
    requests.listSessions, bridgeRequests.sessionChangesSnapshot, requests.listSessionPins, requests.setSessionPinned,
    requests.listProjectPins, requests.setProjectPinned, requests.renameProject, requests.deleteProject,
    requests.renameSession, requests.moveSession, requests.deleteSession, requests.transcript, requests.renderMermaidPreview,
    requests.sentImage, requests.harnesses, requests.reconnectSession, requests.interrupt,
    requests.answer, requests.userTiles, requests.userTileState, requests.persistUserTile,
    requests.probeSessionImage, requests.readSessionImage, requests.listNoteProjects,
    requests.loadProjectNote, requests.saveProjectNote,
    requests.listProjects, requests.projectWorkspace, requests.projectOverview,
    requests.saveProjectSettings, requests.setProjectSessionIncluded,
    requests.listProjectFiles, requests.readProjectFile, requests.searchProjectFiles, requests.projectDiff,
    requests.sessionActivity, requests.sessionAgentTranscript, requests.sessionAgentTranscriptPreview, requests.sessionAgentDetach,
    requests.sessionJobStop, requests.sessionTree, requests.sessionTreeFork, requests.sessionTreeRewind, requests.sessionBtw,
    requests.sessionBtwAsk, requests.sessionBtwCancel, requests.sessionControls, requests.sessionControlsSet,
    requests.harnessesOverview, requests.harnessesSetDefault, requests.usageReport, requests.sessionUsage,
    requests.preferencesSettings, requests.preferencesTools,
    requests.preferencesDocuments, requests.preferencesReadDocument, requests.preferencesModelRoles,
    requests.preferencesEditModelRole, requests.profilesSnapshot, requests.themeEdit, requests.accountsList,
    requests.modelsCatalog, requests.modelsSettings, requests.modelsSettingsStamp,
    requests.agentDefinitions, requests.agentDefinitionChoices, requests.workflowDefinitions,
    requests.jamLibrary, requests.jamReviews, requests.jamSnapshot, requests.jamAction,
    requests.surfacesSnapshot, requests.surfacesOpenUrl, requests.surfacesConnect,
    requests.surfacesOpenAvailable, requests.surfacesClose, requests.surfacesSetCapture, requests.surfacesFrame,
    requests.surfacesRelease, requests.surfacesInput, requests.surfacesDocument, requests.surfacesPage,
    requests.surfacesPreview, requests.surfacesOpenSessionFile,
    requests.processManagerSnapshot, requests.toolsSnapshot, requests.toolsAudit, requests.toolsPlugins, requests.toolsPluginDetails,
    requests.sandboxSnapshot, requests.sandboxRunDetail, requests.updatesOverview, requests.voiceAvailable,
    requests.peersForkRemoteSession,
  ]);
  const confirmation = new Map<Request<unknown[]>, (args: unknown[]) => boolean>();
  function desktopConfirmation<A extends unknown[]>(request: Request<A>, needed: (...args: A) => boolean) {
    confirmation.set(request, args => needed(...args as A));
  }
  desktopConfirmation(requests.preferencesEditRule, (_, edit) => edit.text === null);
  desktopConfirmation(requests.preferencesEditSetting, change =>
    change.kind === 'appRules' && change.harness === 'antigravity' && change.value);
  desktopConfirmation(requests.modelsEdit, (_, change) => change.kind === 'removeCustomProvider');
  desktopConfirmation(requests.agentDefinitionEdit, (_, change) =>
    change.kind === 'delete' || (change.kind === 'save' && change.replace !== null));
  desktopConfirmation(requests.workflowEdit, (_, change) => change.kind === 'delete');

  const handlers = new Map<string, (client: object, args: unknown[]) => Promise<unknown>>();
  function register<A extends unknown[]>(request: Request<A>, run: (client: object, ...args: A) => Promise<unknown>) {
    handlers.set(request.channel, (client, args) => run(client, ...request.parse(args)));
  }
  const voices = new WeakMap<object, {session: string; token: string; ready: Promise<void>}>();
  register(requests.voiceStart, async (client, session, token, offer?: string) => {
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
  register(requests.voiceStatus, async (client, session, token) => {
    await voice(client, session, token);
    const status = parseVoiceStatus(await native.voiceStatus(dataDir, session, token));
    if (!status || status.phase === 'ended') voices.delete(client);
    return status;
  });
  register(requests.voiceMute, async (client, session, token, muted) => {
    await voice(client, session, token);
    return native.voiceMute(dataDir, session, token, muted);
  });
  register(requests.voiceStop, async (client, session, token) => {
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
      const capture = voices.get(client);
      voices.delete(client);
      if (capture) void capture.ready.then(() => native.voiceStop(dataDir, capture.session, capture.token)).catch(() => {});
    },
  };
}
