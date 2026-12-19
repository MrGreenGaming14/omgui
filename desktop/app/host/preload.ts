import { contextBridge, ipcRenderer } from 'electron';
import {syncExtensionBridge} from '../../features/extensions/shared/wiring';
import {bridgeRequests, HARNESSES_CHANGED_CHANNEL, SOURCE_RENDERER_ARG, SOURCE_RENDERER_CHANNEL} from '../composition/ipc';
import type {OmguiApi} from '../composition/api';
import type {WebAccessApi, WebState} from '../../features/web/shared/api';
import {createNotesCloseBridge} from '../../features/notes/shared/wiring';
import { createFastRefreshBridge, createOmguiBridge, createSessionChangesBridge, shouldExposeOmguiBridge } from '../composition/bridge';

const source = process.isMainFrame && process.argv.includes(SOURCE_RENDERER_ARG);
const authorized = source
  ? ipcRenderer.sendSync(SOURCE_RENDERER_CHANNEL) === window.location.href
  : shouldExposeOmguiBridge(process.isMainFrame, window.location.href, process.argv);
if (authorized) {
  const hasUserActivation = () => navigator.userActivation.isActive;
  const detachedGesture = bridgeRequests.detachedGesture;
  const bridge = createOmguiBridge(
    ipcRenderer,
    hasUserActivation,
    action => ipcRenderer.sendSync(detachedGesture.channel, ...detachedGesture.parse([action])) === true,
  );
  syncExtensionBridge(ipcRenderer, bridge);
  const webAccess: WebAccessApi = {
    state: () => ipcRenderer.invoke('web:state') as Promise<WebState>,
    setEnabled: value => ipcRenderer.invoke('web:enable', value) as Promise<WebState>,
    revoke: id => ipcRenderer.invoke('web:revoke', id) as Promise<WebState>,
    copy: () => ipcRenderer.invoke('web:copy') as Promise<void>,
    subscribe: listener => {
      const handler = () => listener();
      ipcRenderer.on('web:changed', handler);
      return () => { ipcRenderer.removeListener('web:changed', handler); };
    },
  };
  const api: OmguiApi = {
    ...bridge,
    host: 'desktop',
    onHarnessesChanged(listener) {
      const handler = () => listener();
      ipcRenderer.on(HARNESSES_CHANGED_CHANNEL, handler);
      return () => { ipcRenderer.removeListener(HARNESSES_CHANGED_CHANNEL, handler); };
    },
    webAccess,
    ...(source && {fastRefresh: createFastRefreshBridge(ipcRenderer, window.location.protocol === 'http:', hasUserActivation)}),
    watchSessionChanges: createSessionChangesBridge(ipcRenderer),
    onNotesCloseRequested: createNotesCloseBridge(ipcRenderer, bridgeRequests.notesCloseReady.channel),
  };
  contextBridge.exposeInMainWorld('omgui', api);
}
