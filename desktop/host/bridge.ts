import type { IpcRenderer, IpcRendererEvent } from 'electron';
import type { OmguiApi } from '../shared/api';
import { DETACHED_GESTURE_ACTIONS } from '../shared/detachedGesture';
import { features, type FeatureApi } from '../shared/features';
import {isNotesCloseId, NOTES_CLOSE_CHANNEL, RENDERER_URL_ARG, requests, SESSION_CHANGES_CHANNEL, type Request, type SessionChangesMessage} from '../shared/ipc';

/** Peer and remote shell actions that share data, run remote commands, or leave the app. */
const gesturePeerActions: Record<string, string> = {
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
  remoteShellOpen: 'Opening a remote shell requires a user gesture.',
  remoteShellSubmit: 'Using a remote shell requires a user gesture.',
  remoteShellKey: 'Using a remote shell requires a user gesture.',
  remoteShellAnswerHostKey: 'Trusting a remote host key requires a user gesture.',
};

export function shouldExposeOmguiBridge(isMainFrame: boolean, currentURL: string, argv: readonly string[]): boolean {
  // A same-origin about:blank window may inherit preload, but must not get its own bridge.
  if (!isMainFrame) return false;
  const rendererURL = argv.find(arg => arg.startsWith(RENDERER_URL_ARG))?.slice(RENDERER_URL_ARG.length);
  return currentURL === rendererURL;
}

export function createFastRefreshBridge(ipc: Pick<IpcRenderer, 'invoke'>, enabled: boolean, hasUserActivation: () => boolean) {
  return {
    enabled,
    async toggle(...args: unknown[]): Promise<void> {
      if (!hasUserActivation()) throw new Error('Switching Fast Refresh requires a user gesture.');
      const request = requests.toggleFastRefresh;
      await ipc.invoke(request.channel, ...request.parse(args));
    },
  };
}

export function createOmguiBridge(
  ipc: Pick<IpcRenderer, 'invoke' | 'sendSync'>,
  hasUserActivation: () => boolean,
  detachedGesture: (action: string) => boolean = () => false,
): Omit<OmguiApi, 'watchSessionChanges' | 'onNotesCloseRequested'> {
  async function invoke<T>(request: Request<unknown[]>, args: readonly unknown[]): Promise<T> {
    return ipc.invoke(request.channel, ...request.parse(args));
  }

  // Detached tile portals run in this realm, so their genuine input never
  // activates this document. Borrow main's action-scoped gesture only for the
  // narrowed actions a detached tile may own; every other call keeps relying
  // on this document's activation alone.
  function hasGesture(action: string): boolean {
    if (hasUserActivation()) return true;
    if (!DETACHED_GESTURE_ACTIONS.has(action)) return false;
    try {
      return detachedGesture(action) === true;
    } catch {
      return false;
    }
  }

  return {
    ...Object.fromEntries(Object.entries(features).map(([name, request]) => [name, async (...args: unknown[]) => {
      if (name === 'jamLibrary' || name === 'jamAction') {
        const parsed = request.parse(args);
        const {kind} = parsed[1] as {kind: string};
        if (kind === 'review' && !hasGesture('jamReview')) {
          return Promise.reject(new Error('Reviewing a Jam program requires a user gesture.'));
        }
        if ((kind === 'run' || kind === 'save') && !hasGesture('jamLibrary')) {
          return Promise.reject(new Error('Running or saving a Jam requires a user gesture.'));
        }
        return ipc.invoke(request.channel, ...parsed);
      }
      if (name === 'voiceStart' && !hasUserActivation()) {
        return Promise.reject(new Error('Starting live voice requires a user gesture.'));
      }
      if ((name === 'terminalStart' || name === 'terminalSubmit') && !hasUserActivation()) {
        return Promise.reject(new Error('Using the local shell requires a user gesture.'));
      }
      if (name === 'accountsLoginOpenUrl' && !hasUserActivation()) {
        return Promise.reject(new Error('Opening a sign-in link in your browser requires a user gesture.'));
      }
      if (name === 'accountsLoginCopyUrl' && !hasUserActivation()) {
        return Promise.reject(new Error('Copying a sign-in link requires a user gesture.'));
      }
      if ((name === 'harnessesChooseExecutable' || name === 'harnessesResetExecutable') && !hasUserActivation()) {
        return Promise.reject(new Error('Changing a harness program requires a user gesture.'));
      }
      if (name === 'accountsSignOut' && !hasUserActivation()) {
        return Promise.reject(new Error('Signing out requires a user gesture.'));
      }
      if ((name === 'processManagerRustTrust' || name === 'processManagerRustRevoke') && !hasGesture(name)) {
        return Promise.reject(new Error('Changing Rust sharing trust requires a user gesture.'));
      }
      if ((name === 'processManagerInterrupt' || name === 'processManagerPause' ||
          name === 'processManagerResume' || name === 'processManagerRequestStop' ||
          name === 'processManagerConfirmStop') && !hasUserActivation()) {
        return Promise.reject(new Error('Controlling a workload requires a user gesture.'));
      }
      if ((name === 'surfacesOpenUrl' || name === 'surfacesOpenFile' || name === 'surfacesConnect' ||
          name === 'surfacesOpenAvailable' || name === 'surfacesClose' || name === 'surfacesSetCapture' ||
          name === 'surfacesOpenLink') && !hasGesture(name)) {
        return Promise.reject(new Error('Opening or closing a surface requires a user gesture.'));
      }
      if (Object.hasOwn(gesturePeerActions, name) && !hasGesture(name)) {
        return Promise.reject(new Error(gesturePeerActions[name]));
      }
      if ((name === 'toolsAddServer' || name === 'toolsImportSubmit' || name === 'toolsServerAction' ||
          name === 'toolsSaveLimits' || name === 'sandboxSave' || name === 'sandboxRunApply' || name === 'toolsPluginRun' ||
          name === 'toolsOpenAgyMarketplace' || name === 'toolsAnswerHostPrompt') && !hasGesture(name)) {
        return Promise.reject(new Error('Changing tools requires a user gesture.'));
      }
      if (name === 'importSession' && !hasUserActivation()) {
        return Promise.reject(new Error('Importing a session requires a user gesture.'));
      }
      if (name === 'exportSession' && !hasUserActivation()) {
        return Promise.reject(new Error('Exporting a session requires a user gesture.'));
      }
      if (name === 'chooseProjectFolder' && !hasUserActivation()) {
        return Promise.reject(new Error('Choosing a project folder requires a user gesture.'));
      }
      if (name === 'setProjectFolder' && !hasUserActivation()) {
        return Promise.reject(new Error('Changing a project folder requires a user gesture.'));
      }
      if (name === 'profilesExport' && !hasGesture(name)) {
        return Promise.reject(new Error('Exporting a profile requires a user gesture.'));
      }
      if (name === 'profilesImport' && !hasGesture(name)) {
        return Promise.reject(new Error('Importing a profile requires a user gesture.'));
      }
      if (name === 'profilesOpenFolder' && !hasGesture(name)) {
        return Promise.reject(new Error('Opening the profile folder requires a user gesture.'));
      }
      if (name === 'profilesDelete' && !hasGesture(name)) {
        return Promise.reject(new Error('Deleting a profile requires a user gesture.'));
      }
      if (name === 'profilesPrepareButton' && !hasGesture(name)) {
        return Promise.reject(new Error('Running a profile button requires a user gesture.'));
      }
      return invoke(request, args);
    }])) as unknown as FeatureApi,
    listSessions: (...args: unknown[]) => invoke(requests.listSessions, args),
    listSessionPins: (...args: unknown[]) => invoke(requests.listSessionPins, args),
    setSessionPinned: (...args: unknown[]) => invoke(requests.setSessionPinned, args),
    listProjectPins: (...args: unknown[]) => invoke(requests.listProjectPins, args),
    setProjectPinned: (...args: unknown[]) => invoke(requests.setProjectPinned, args),
    renameProject: (...args: unknown[]) => invoke(requests.renameProject, args),
    deleteProject: (...args: unknown[]) => invoke(requests.deleteProject, args),
    renameSession: (...args: unknown[]) => invoke(requests.renameSession, args),
    moveSession: (...args: unknown[]) => invoke(requests.moveSession, args),
    deleteSession: (...args: unknown[]) => hasUserActivation()
      ? invoke(requests.deleteSession, args)
      : Promise.reject(new Error('Deleting a session requires a user gesture.')),
    transcript: (...args: unknown[]) => invoke(requests.transcript, args),
    renderMermaidPreview: (...args: unknown[]) => invoke(requests.renderMermaidPreview, args),
    copyFullOutput: (...args: unknown[]) => hasUserActivation()
      ? invoke(requests.copyFullOutput, args)
      : Promise.reject(new Error('Copying the full output requires a user gesture.')),
    sentImage: (...args: unknown[]) => invoke(requests.sentImage, args),
    harnesses: (...args: unknown[]) => invoke(requests.harnesses, args),
    startSession: (...args: unknown[]) => invoke(requests.startSession, args),
    reconnectSession: (...args: unknown[]) => invoke(requests.reconnectSession, args),
    send: (...args: unknown[]) => invoke(requests.send, args),
    awaitDelivery: (...args: unknown[]) => invoke(requests.awaitDelivery, args),
    withdrawQueuedMessage: (...args: unknown[]) => invoke(requests.withdrawQueuedMessage, args),
    interrupt: (...args: unknown[]) => invoke(requests.interrupt, args),
    answer: (...args: unknown[]) => invoke(requests.answer, args),
    backgroundMode: (...args: unknown[]) => invoke(requests.backgroundMode, args),
    setBackgroundMode: (...args: unknown[]) => hasUserActivation()
      ? invoke(requests.setBackgroundMode, args)
      : Promise.reject(new Error('Changing background mode requires a user gesture.')),
    quitApp: (...args: unknown[]) => hasUserActivation()
      ? invoke(requests.quitApp, args)
      : Promise.reject(new Error('Quitting requires a user gesture.')),
    loadLayout: (...args: unknown[]) => invoke(requests.loadLayout, args),
    saveLayout: (...args: unknown[]) => invoke(requests.saveLayout, args),
    userTiles: (...args: unknown[]) => invoke(requests.userTiles, args),
    userTilePreview: (...args: unknown[]) => invoke(requests.userTilePreview, args),
    saveUserTile: (...args: unknown[]) => invoke(requests.saveUserTile, args),
    grantUserTile: (...args: unknown[]) => invoke(requests.grantUserTile, args),
    runUserTile: (...args: unknown[]) => invoke(requests.runUserTile, args),
    probeSessionImage: (...args: unknown[]) => invoke(requests.probeSessionImage, args),
    readSessionImage: (...args: unknown[]) => hasUserActivation()
      ? invoke(requests.readSessionImage, args)
      : Promise.reject(new Error('Opening a local image requires a user gesture.')),
    listNoteProjects: (...args: unknown[]) => invoke(requests.listNoteProjects, args),
    chooseNoteProject: (...args: unknown[]) => hasUserActivation()
      ? invoke(requests.chooseNoteProject, args)
      : Promise.reject(new Error('Choosing a project folder requires a user gesture.')),
    loadProjectNote: (...args: unknown[]) => invoke(requests.loadProjectNote, args),
    saveProjectNote: (...args: unknown[]) => invoke(requests.saveProjectNote, args),
    answerNotesClose: (...args: unknown[]) => invoke(requests.answerNotesClose, args),
    authorizeTileWindow: (...args: unknown[]) => {
      if (!hasUserActivation()) return null;
      const request = requests.authorizeTileWindow;
      return ipc.sendSync(request.channel, ...request.parse(args));
    },
  };
}

export function createNotesCloseBridge(ipc: Pick<IpcRenderer, 'on' | 'removeListener' | 'sendSync'>): OmguiApi['onNotesCloseRequested'] {
  let subscribed = false;
  return listener => {
    if (typeof listener !== 'function' || subscribed) throw new TypeError('Expected one notes close listener');
    const request = requests.notesCloseReady;
    function dispatch(_event: IpcRendererEvent, id: unknown) {
      if (isNotesCloseId(id)) listener(id);
    }
    ipc.on(NOTES_CLOSE_CHANNEL, dispatch);
    if (ipc.sendSync(request.channel, true) !== true) {
      ipc.removeListener(NOTES_CLOSE_CHANNEL, dispatch);
      throw new Error('Could not register notes close listener');
    }
    subscribed = true;
    let active = true;
    return () => {
      if (!active) return;
      active = false;
      subscribed = false;
      ipc.removeListener(NOTES_CLOSE_CHANNEL, dispatch);
      ipc.sendSync(request.channel, false);
    };
  };
}

type SessionChangesEvent = (event: IpcRendererEvent, message: SessionChangesMessage) => void;

interface SessionChangesIpc {
  invoke: IpcRenderer['invoke'];
  on(channel: string, listener: SessionChangesEvent): void;
  removeListener(channel: string, listener: SessionChangesEvent): void;
}

export function createSessionChangesBridge(
  ipc: SessionChangesIpc,
): OmguiApi['watchSessionChanges'] {
  type Subscription = {listener: Parameters<OmguiApi['watchSessionChanges']>[0]; revision?: number};
  const subscriptions = new Map<symbol, Subscription>();
  function deliver(subscription: Subscription, {revision, changes}: SessionChangesMessage) {
    const previous = subscription.revision;
    if (previous !== undefined && revision <= previous) return;
    subscription.revision = revision;
    // The first notification or a dropped push requires rereading the current state.
    if (changes && !changes.resync && (previous === undefined || revision > previous + 1)) {
      subscription.listener({cursor: changes.cursor, resync: true, changed: [], removed: []});
    } else {
      subscription.listener(changes);
    }
  }
  function dispatch(_event: IpcRendererEvent, message: SessionChangesMessage) {
    for (const subscription of subscriptions.values()) deliver(subscription, message);
  }

  return listener => {
    if (typeof listener !== 'function') throw new TypeError('Expected a session changes listener');
    const key = Symbol();
    if (subscriptions.size === 0) ipc.on(SESSION_CHANGES_CHANNEL, dispatch);
    subscriptions.set(key, {listener});
    void ipc.invoke(requests.sessionChangesSnapshot.channel).then((message: SessionChangesMessage) => {
      const subscription = subscriptions.get(key);
      if (subscription) deliver(subscription, message);
    }, () => {
      const subscription = subscriptions.get(key);
      if (subscription && subscription.revision === undefined) subscription.listener(null);
    });
    return () => {
      if (subscriptions.delete(key) && subscriptions.size === 0) {
        ipc.removeListener(SESSION_CHANGES_CHANNEL, dispatch);
      }
    };
  };
}
