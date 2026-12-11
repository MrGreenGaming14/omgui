import { contextBridge, ipcRenderer } from 'electron';
import { requests } from '../shared/ipc';
import { createOmguiBridge, shouldExposeOmguiBridge } from './bridge';

if (shouldExposeOmguiBridge(process.isMainFrame, window.location.href, process.argv)) {
  const detachedGesture = requests.detachedGesture;
  contextBridge.exposeInMainWorld('omgui', createOmguiBridge(
    ipcRenderer,
    () => navigator.userActivation.isActive,
    // A detached tile portal runs in this realm, so its clicks never activate
    // this document. Main lends that native input only while the popup it owns
    // is focused and the action belongs to that popup's own tile.
    action => ipcRenderer.sendSync(detachedGesture.channel, ...detachedGesture.parse([action])) === true,
  ));
}
