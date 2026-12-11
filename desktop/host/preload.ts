import { contextBridge, ipcRenderer } from 'electron';
import { requests } from '../shared/ipc';
import type { OmguiApi } from '../shared/api';
import { createNotesCloseBridge, createOmguiBridge, createSessionChangesBridge, shouldExposeOmguiBridge } from './bridge';

if (shouldExposeOmguiBridge(process.isMainFrame, window.location.href, process.argv)) {
  const detachedGesture = requests.detachedGesture;
  const bridge = createOmguiBridge(
    ipcRenderer,
    () => navigator.userActivation.isActive,
    // A detached tile portal runs in this realm, so its clicks never activate
    // this document. Main lends that native input only while the popup it owns
    // is focused and the action belongs to that popup's own tile.
    action => ipcRenderer.sendSync(detachedGesture.channel, ...detachedGesture.parse([action])) === true,
  );
  const api: OmguiApi = {
    ...bridge,
    watchSessionChanges: createSessionChangesBridge(ipcRenderer),
    onNotesCloseRequested: createNotesCloseBridge(ipcRenderer),
  };
  contextBridge.exposeInMainWorld('omgui', api);
}
