import {createOmguiBridge, createSessionChangesBridge} from '../composition/bridge';
import {bridgeRequests, requests} from '../composition/ipc';
import {webProtocol} from '../composition/web';
import type {OmguiApi} from '../composition/api';
import {allowsDetachedGesture} from '../composition/detachedGestures';
import {createNotesUnloadGuard} from '../../features/notes/renderer/wiring';
import {webActions} from './api';
import {createRoot} from 'react-dom/client';
import {ToastViewport} from '@astryxdesign/core/Toast';
import {browserEnvironment, createWebConnection, startWebConnection} from './connection';
import {Workspace} from '../renderer/index';
import {WebApp} from './WebApp';
import {WebConnected} from '../../features/navigation/renderer/wiring';
import {attachTheme} from '../../features/theme/renderer/wiring';
import './web.css';

type ChangesIpc = Parameters<typeof createSessionChangesBridge>[0];
const web = createWebConnection(browserEnvironment(document), webProtocol);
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
  host: 'browser',
  onHarnessesChanged: web.onHarnessesChanged,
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
    <WebApp web={web} WebConnected={WebConnected} attachTheme={attachTheme}><Workspace /></WebApp>
  </ToastViewport>,
);
