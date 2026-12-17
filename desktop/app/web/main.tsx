import {createOmguiBridge, createSessionChangesBridge} from '../composition/bridge';
import {bridgeRequests, requests} from '../composition/ipc';
import {webProtocol} from '../composition/web';
import type {OmguiApi} from '../shared/api';
import {allowsDetachedGesture} from '../../features/tiling/shared/api';
import {createNotesUnloadGuard} from '../../features/notes/renderer/api';
import {webActions} from './api';
import {createRoot} from 'react-dom/client';
import {ToastViewport} from '@astryxdesign/core/Toast';
import {createWebConnection, startWebConnection} from './connection';
import {WebApp} from './WebApp';
import {WebConnected} from '../../features/navigation/renderer/api';
import {attachTheme} from '../../features/theme/renderer/api';
import './web.css';

type ChangesIpc = Parameters<typeof createSessionChangesBridge>[0];
const web = createWebConnection({
  fetch: (url, init) => fetch(url, init),
  events: url => new EventSource(url),
  now: () => Date.now(),
  setTimer(run, ms) {
    const timer = setTimeout(run, ms);
    return () => clearTimeout(timer);
  },
  visible: () => document.visibilityState === 'visible',
  online: () => navigator.onLine,
  workspaceChanged: () => window.dispatchEvent(new Event('omgui-workspace-changed')),
}, webProtocol);
const {sessionChanges} = web;
const notes = createNotesUnloadGuard(() => location.reload());
const {invoke, sendSync, detachedGesture} = webActions(web, {
  requests, bridgeRequests, allowsDetachedGesture, answerNotesClose: notes.answer,
});
const changesIpc: ChangesIpc = {
  invoke,
  on(_channel, listener) {
    sessionChanges.add(message => listener(null as never, message));
  },
  removeListener() {
    sessionChanges.clear();
  },
};

const api: OmguiApi = {
  ...createOmguiBridge({invoke, sendSync}, () => navigator.userActivation.isActive, detachedGesture),
  watchSessionChanges: createSessionChangesBridge(changesIpc),
  onNotesCloseRequested: notes.subscribe,
};
Object.defineProperty(window, 'omgui', {value: api});

addEventListener('beforeunload', notes.request);
addEventListener('beforeunload', notes.decide);
addEventListener('pageshow', event => { if (event.persisted) notes.restore(); });

startWebConnection(web);
createRoot(document.getElementById('root')!).render(
  <ToastViewport position="bottomEnd">
    <WebApp web={web} WebConnected={WebConnected} attachTheme={attachTheme} />
  </ToastViewport>,
);
