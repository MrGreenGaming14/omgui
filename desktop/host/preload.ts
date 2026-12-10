import { contextBridge, ipcRenderer } from 'electron';
import { createOmguiBridge, shouldExposeOmguiBridge } from './bridge';

if (shouldExposeOmguiBridge(process.isMainFrame, window.location.href, process.argv)) {
  contextBridge.exposeInMainWorld('omgui', createOmguiBridge(ipcRenderer, () => navigator.userActivation.isActive));
}
