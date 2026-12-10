import { contextBridge, ipcRenderer } from 'electron';
import type { OmguiApi } from '../shared/api';
import { RENDERER_URL_ARG, requests, type Request } from '../shared/ipc';

async function invoke<T>(request: Request<unknown[]>, args: readonly unknown[]): Promise<T> {
  return ipcRenderer.invoke(request.channel, ...request.parse(args));
}

const api: OmguiApi = {
  listSessions: (...args: unknown[]) => invoke(requests.listSessions, args),
  transcript: (...args: unknown[]) => invoke(requests.transcript, args),
  harnesses: (...args: unknown[]) => invoke(requests.harnesses, args),
  startSession: (...args: unknown[]) => invoke(requests.startSession, args),
  send: (...args: unknown[]) => invoke(requests.send, args),
  interrupt: (...args: unknown[]) => invoke(requests.interrupt, args),
  answer: (...args: unknown[]) => invoke(requests.answer, args),
  loadLayout: (...args: unknown[]) => invoke(requests.loadLayout, args),
  saveLayout: (...args: unknown[]) => invoke(requests.saveLayout, args),
  userTiles: (...args: unknown[]) => invoke(requests.userTiles, args),
  saveUserTile: (...args: unknown[]) => invoke(requests.saveUserTile, args),
  grantUserTile: (...args: unknown[]) => invoke(requests.grantUserTile, args),
  runUserTile: (...args: unknown[]) => invoke(requests.runUserTile, args),
  authorizeTileWindow: (...args: unknown[]) => {
    if (!navigator.userActivation.isActive) return null;
    const request = requests.authorizeTileWindow;
    return ipcRenderer.sendSync(request.channel, ...request.parse(args));
  },
};

// A same-origin about:blank window can share the renderer process, but it
// must never get its own privileged bridge even if it inherits preload.
const rendererURL = process.argv.find(arg => arg.startsWith(RENDERER_URL_ARG))?.slice(RENDERER_URL_ARG.length);
if (process.isMainFrame && window.location.href === rendererURL) {
  contextBridge.exposeInMainWorld('omgui', api);
}
