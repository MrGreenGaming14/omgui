import type {AsyncApi} from './api';
import {requestsFor} from '../shared/request';
import type {Channels} from '../shared/features';
import {features, type FeatureApi} from './features';
import {isHarnessId, isNodeId, type SessionChangesMessage} from '../shared/ipc';
import {fitsUtf8} from '../shared/validation';
import {parseFullOutputId, parseSentImageKey} from '../../features/transcript/shared/api';
import {parseSessionId} from '../shared/sessionId';
import {parseSend} from '../../features/composer/shared/wiring';
import {type Tile, type LayoutState, isTile} from '../../features/tiling/shared/api';
import {DETACHED_GESTURE_ACTIONS} from './detachedGestures';
import {parseLayout} from '../../features/tiling/shared/wiring';
import type {SessionLaunchChoices} from '../../features/sessions/shared/api';
import {parseSessionLaunchChoices} from '../../features/session-controls/shared/wiring';
import {parseProjectName} from '../shared/projectName';
import {isNoteRevision, isNotesCloseId} from '../../features/notes/shared/wiring';
import {nativeImagePath} from '../../features/images/shared/wiring';
import {isMermaidPreviewSource} from '../../features/mermaid/shared/wiring';

const MAX_ANSWER_VALUES = 256;
const MAX_ANSWER_LENGTH = 1_048_576;
export const MAX_LAYOUT_BYTES = 65_536;
export const RENDERER_URL_ARG = '--omgui-renderer-url=';
export const SOURCE_RENDERER_ARG = '--omgui-source-renderer';
export const SOURCE_RENDERER_CHANNEL = 'omgui:sourceRenderer';
export const SESSION_CHANGES_CHANNEL = 'omgui:sessionChanges';
export const HARNESSES_CHANGED_CHANNEL = 'omgui:harnessesChanged';

function parseHarnessId(value: unknown): string {
  if (!isHarnessId(value)) throw new TypeError('Invalid harness ID');
  return value;
}

function parseAnswer([id, decision, values, reason]: readonly unknown[]): [string, string, string[], string] {
  if (!isNodeId(decision)) throw new TypeError('Invalid decision ID');
  if (!Array.isArray(values) || values.length > MAX_ANSWER_VALUES ||
      typeof reason !== 'string' || reason.length > MAX_ANSWER_LENGTH || reason.includes('\0')) {
    throw new TypeError('Invalid decision answer');
  }
  let totalLength = reason.length;
  for (const value of values) {
    if (typeof value !== 'string' || value.length > MAX_ANSWER_LENGTH - totalLength || value.includes('\0')) {
      throw new TypeError('Invalid decision answer');
    }
    totalLength += value.length;
  }
  return [parseSessionId(id), decision, values, reason];
}

function requireLayout(value: unknown): LayoutState {
  const layout = parseLayout(value);
  if (!layout) throw new TypeError('Invalid desktop layout');
  return layout;
}

export function parseStoredLayout(bytes: Uint8Array): LayoutState | null {
  if (bytes.length > MAX_LAYOUT_BYTES) return null;
  try {
    return parseLayout(JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes)));
  } catch {
    return null;
  }
}

function parseTile(value: unknown): Tile {
  if (isTile(value)) return value;
  throw new TypeError('Invalid desktop tile');
}

function parseSaveProjectNote([project, revision, text, shared]: readonly unknown[]): [string, string, string, boolean] {
  if (!isNoteRevision(revision) || typeof text !== 'string' || /[\uD800-\uDFFF]/u.test(text) || typeof shared !== 'boolean') {
    throw new TypeError('Invalid project note edit');
  }
  return [parseProjectName(project), revision, text, shared];
}

function parseSessionImage([id, destination]: readonly unknown[]): [string, string] {
  if (typeof destination !== 'string') throw new TypeError('Invalid local image reference');
  const path = nativeImagePath(destination);
  if (path === 'unsupported' || path === 'disallowed') throw new TypeError('Invalid local image reference');
  return [parseSessionId(id), destination];
}

function parseDeliveryReceipt([id, receipt]: readonly unknown[]): [string, string] {
  if (typeof receipt !== 'string' || !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(receipt)) {
    throw new TypeError('Invalid delivery receipt');
  }
  return [parseSessionId(id), receipt];
}

interface BridgeApi {
  toggleFastRefresh(): Promise<void>;
  sessionChangesSnapshot(): Promise<SessionChangesMessage>;
  detachedGesture(action: string): boolean;
  notesCloseReady(ready: boolean): boolean;
  authorizeTileWindow(tile: Tile): string | null;
}
type CoreApi = Omit<AsyncApi, keyof FeatureApi>;
const request = requestsFor<CoreApi & BridgeApi>({
  activation: {
    deleteSession: 'Deleting a session requires a user gesture.',
    copyFullOutput: 'Copying the full output requires a user gesture.',
    setBackgroundMode: 'Changing background mode requires a user gesture.',
    quitApp: 'Quitting requires a user gesture.',
    readSessionImage: 'Opening a local image requires a user gesture.',
    chooseNoteProject: 'Choosing a project folder requires a user gesture.',
  },
});

export const requests = {
  ...features,
  listSessions: request('listSessions', 0, () => []),
  listSessionPins: request('listSessionPins', 0, () => []),
  setSessionPinned: request('setSessionPinned', 2, ([id, pinned]) => {
    if (typeof pinned !== 'boolean') throw new TypeError('Invalid session pin state');
    return [parseSessionId(id), pinned];
  }),
  listProjectPins: request('listProjectPins', 0, () => []),
  setProjectPinned: request('setProjectPinned', 2, ([project, pinned]) => {
    if (typeof pinned !== 'boolean') throw new TypeError('Invalid project pin state');
    return [parseProjectName(project), pinned];
  }),
  renameProject: request('renameProject', 2, ([from, to]) => [parseProjectName(from), parseProjectName(to)]),
  deleteProject: request('deleteProject', 1, ([project]) => [parseProjectName(project)]),
  renameSession: request('renameSession', 2, ([id, value]) => {
    const title = typeof value === 'string' ? value.trim() : '';
    if (!title || /[\p{Cc}\uD800-\uDFFF]/u.test(title) || !fitsUtf8(title, 4096)) {
      throw new TypeError('Invalid session title');
    }
    return [parseSessionId(id), title];
  }),
  moveSession: request('moveSession', 2, ([id, project]) =>
    [parseSessionId(id), project === null ? null : parseProjectName(project)]),
  deleteSession: request('deleteSession', 1, ([id]) => [parseSessionId(id)]),
  transcript: request('transcript', 1, ([id]) => [parseSessionId(id)]),
  renderMermaidPreview: request('renderMermaidPreview', 1, ([source]) => {
    if (typeof source !== 'string' || !isMermaidPreviewSource(source)) throw new TypeError('Invalid Mermaid preview source');
    return [source];
  }),
  copyFullOutput: request('copyFullOutput', 2, ([id, value]) => {
    const [scope, callId] = parseFullOutputId(value);
    if (scope !== parseSessionId(id)) throw new TypeError('Full output reference belongs to a different session');
    return [scope, callId];
  }),
  sentImage: request('sentImage', 2, ([id, key]) => [parseSessionId(id), parseSentImageKey(key)]),
  harnesses: request('harnesses', null, (args): [target?: 'omp2'] => {
    if (args.length === 0) return [];
    if (args.length === 1 && args[0] === 'omp2') return ['omp2'];
    throw new TypeError("harnesses expects no arguments or 'omp2'");
  }),
  startSession: request('startSession', null, (args): [string, SessionLaunchChoices?, string?] => {
    if (args.length < 1 || args.length > 3) throw new TypeError('startSession expects a harness, optional launch choices and optional project');
    const harness = parseHarnessId(args[0]);
    const choices = args[1] === undefined ? undefined : parseSessionLaunchChoices(args[1]);
    if (args[2] !== undefined) return [harness, choices, parseProjectName(args[2])];
    return choices === undefined ? [harness] : [harness, choices];
  }),
  reconnectSession: request('reconnectSession', 1, ([id]) => [parseSessionId(id)]),
  send: request('send', null, parseSend),
  awaitDelivery: request('awaitDelivery', 2, parseDeliveryReceipt),
  withdrawQueuedMessage: request('withdrawQueuedMessage', 2, parseDeliveryReceipt),
  interrupt: request('interrupt', 1, ([id]) => [parseSessionId(id)]),
  answer: request('answer', 4, parseAnswer),
  backgroundMode: request('backgroundMode', 0, () => []),
  setBackgroundMode: request('setBackgroundMode', 1, ([enabled]) => {
    if (typeof enabled !== 'boolean') throw new TypeError('Invalid background mode');
    return [enabled];
  }),
  quitApp: request('quitApp', 0, () => []),
  loadLayout: request('loadLayout', 0, () => []),
  saveLayout: request('saveLayout', 1, ([layout]) => [requireLayout(layout)]),
  probeSessionImage: request('probeSessionImage', 2, parseSessionImage),
  readSessionImage: request('readSessionImage', 2, parseSessionImage),
  listNoteProjects: request('listNoteProjects', 0, () => []),
  chooseNoteProject: request('chooseNoteProject', 0, () => []),
  loadProjectNote: request('loadProjectNote', 1, ([project]) => [parseProjectName(project)]),
  saveProjectNote: request('saveProjectNote', 4, parseSaveProjectNote),
  answerNotesClose: request('answerNotesClose', 2, ([id, answer]): Parameters<CoreApi['answerNotesClose']> => {
    if (!isNotesCloseId(id) || (answer !== 'prompt' && answer !== 'allow' && answer !== 'cancel')) {
      throw new TypeError('Invalid notes close answer');
    }
    return [id, answer];
  }),
} satisfies Channels<AsyncApi>;

export const bridgeRequests = {
  toggleFastRefresh: request('toggleFastRefresh', 0, () => []),
  sessionChangesSnapshot: request('sessionChangesSnapshot', 0, () => []),
  authorizeTileWindow: request('authorizeTileWindow', 1, ([tile]) => [parseTile(tile)]),
  detachedGesture: request('detachedGesture', 1, ([action]) => {
    if (typeof action !== 'string' || !DETACHED_GESTURE_ACTIONS.has(action)) {
      throw new TypeError('Invalid detached gesture action');
    }
    return [action];
  }),
  notesCloseReady: request('notesCloseReady', 1, ([ready]) => {
    if (typeof ready !== 'boolean') throw new TypeError('Invalid notes close readiness');
    return [ready];
  }),
} satisfies Channels<BridgeApi>;

export function assertRendererSender(
  senderIsMainFrame: boolean,
  senderURL: string | undefined,
  expectedURL: string,
): void {
  if (!senderIsMainFrame || senderURL !== expectedURL) {
    throw new Error('Unauthorized desktop IPC sender');
  }
}

interface TileWindowRequest {
  url: string;
  frameName: string;
  features: string;
  disposition: string;
  postBody?: unknown;
}

export function tileWindowPolicy() {
  let grant: { tile: Tile; frameName: string; until: number } | undefined;
  return {
    authorize(tile: Tile, nonce: string, now: number): string {
      const frameName = `omgui-tile-${tile}-${nonce}`;
      grant = { tile, frameName, until: now + 1_000 };
      return frameName;
    },
    take({ url, frameName, features, disposition, postBody }: TileWindowRequest, now: number): Tile | null {
      const pending = grant;
      grant = undefined;
      return pending && now < pending.until && frameName === pending.frameName &&
        url === 'about:blank' && features === '' && postBody == null &&
        (disposition === 'foreground-tab' || disposition === 'new-window')
        ? pending.tile
        : null;
    },
  };
}

export interface IpcRegistry {
  requests: typeof requests;
  bridgeRequests: typeof bridgeRequests;
}
