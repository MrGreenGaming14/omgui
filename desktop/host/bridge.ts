import type { IpcRenderer } from 'electron';
import type { OmguiApi } from '../shared/api';
import { features, type FeatureApi } from '../shared/features';
import { RENDERER_URL_ARG, requests, type Request } from '../shared/ipc';

export function shouldExposeOmguiBridge(isMainFrame: boolean, currentURL: string, argv: readonly string[]): boolean {
  // A same-origin about:blank window may inherit preload, but must not get its own bridge.
  if (!isMainFrame) return false;
  const rendererURL = argv.find(arg => arg.startsWith(RENDERER_URL_ARG))?.slice(RENDERER_URL_ARG.length);
  return currentURL === rendererURL;
}

export function createOmguiBridge(
  ipc: Pick<IpcRenderer, 'invoke' | 'sendSync'>,
  hasUserActivation: () => boolean,
): OmguiApi {
  async function invoke<T>(request: Request<unknown[]>, args: readonly unknown[]): Promise<T> {
    return ipc.invoke(request.channel, ...request.parse(args));
  }

  return {
    ...Object.fromEntries(Object.entries(features).map(([name, request]) => [name, (...args: unknown[]) => {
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
      if ((name === 'processManagerInterrupt' || name === 'processManagerPause' ||
          name === 'processManagerResume' || name === 'processManagerRequestStop' ||
          name === 'processManagerConfirmStop') && !hasUserActivation()) {
        return Promise.reject(new Error('Controlling a workload requires a user gesture.'));
      }
      if ((name === 'surfacesOpenUrl' || name === 'surfacesOpenFile' || name === 'surfacesConnect' ||
          name === 'surfacesOpenAvailable' || name === 'surfacesClose' || name === 'surfacesSetCapture' ||
          name === 'surfacesOpenLink') && !hasUserActivation()) {
        return Promise.reject(new Error('Opening or closing a surface requires a user gesture.'));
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
      if (name === 'profilesExport' && !hasUserActivation()) {
        return Promise.reject(new Error('Exporting a profile requires a user gesture.'));
      }
      if (name === 'profilesImport' && !hasUserActivation()) {
        return Promise.reject(new Error('Importing a profile requires a user gesture.'));
      }
      if (name === 'profilesOpenFolder' && !hasUserActivation()) {
        return Promise.reject(new Error('Opening the profile folder requires a user gesture.'));
      }
      if (name === 'profilesDelete' && !hasUserActivation()) {
        return Promise.reject(new Error('Deleting a profile requires a user gesture.'));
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
    sentImage: (...args: unknown[]) => invoke(requests.sentImage, args),
    harnesses: (...args: unknown[]) => invoke(requests.harnesses, args),
    startSession: (...args: unknown[]) => invoke(requests.startSession, args),
    reconnectSession: (...args: unknown[]) => invoke(requests.reconnectSession, args),
    send: (...args: unknown[]) => invoke(requests.send, args),
    awaitDelivery: (...args: unknown[]) => invoke(requests.awaitDelivery, args),
    withdrawQueuedMessage: (...args: unknown[]) => invoke(requests.withdrawQueuedMessage, args),
    interrupt: (...args: unknown[]) => invoke(requests.interrupt, args),
    answer: (...args: unknown[]) => invoke(requests.answer, args),
    loadLayout: (...args: unknown[]) => invoke(requests.loadLayout, args),
    saveLayout: (...args: unknown[]) => invoke(requests.saveLayout, args),
    userTiles: (...args: unknown[]) => invoke(requests.userTiles, args),
    userTilePreview: (...args: unknown[]) => invoke(requests.userTilePreview, args),
    saveUserTile: (...args: unknown[]) => invoke(requests.saveUserTile, args),
    grantUserTile: (...args: unknown[]) => invoke(requests.grantUserTile, args),
    runUserTile: (...args: unknown[]) => invoke(requests.runUserTile, args),
    probeSessionPng: (...args: unknown[]) => invoke(requests.probeSessionPng, args),
    readSessionPng: (...args: unknown[]) => hasUserActivation()
      ? invoke(requests.readSessionPng, args)
      : Promise.reject(new Error('Opening a local image requires a user gesture.')),
    listNoteProjects: (...args: unknown[]) => invoke(requests.listNoteProjects, args),
    chooseNoteProject: (...args: unknown[]) => hasUserActivation()
      ? invoke(requests.chooseNoteProject, args)
      : Promise.reject(new Error('Choosing a project folder requires a user gesture.')),
    loadProjectNote: (...args: unknown[]) => invoke(requests.loadProjectNote, args),
    saveProjectNote: (...args: unknown[]) => invoke(requests.saveProjectNote, args),
    authorizeTileWindow: (...args: unknown[]) => {
      if (!hasUserActivation()) return null;
      const request = requests.authorizeTileWindow;
      return ipc.sendSync(request.channel, ...request.parse(args));
    },
  };
}
