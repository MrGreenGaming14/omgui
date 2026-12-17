import './api';
import {requestsFor, type Request} from '../shared/request';
import type {Channels} from '../shared/features';
import type {features, FeatureApi} from './features';
import {
  MAX_USER_TILE_SOURCE_BYTES, MAX_USER_TILE_TITLE_BYTES,
  type TileEvent, type TileNode, type UnavailableUserTile, type UserTileCatalog,
  type UserTileDef, type UserTileInput,
} from '../shared/api';
import {
  fitsUtf8, hasExactKeys, isHarnessId, isNodeId, parseFullOutputId, parseSentImageKey, type AsyncApi,
} from '../shared/ipc';
import {parseSessionId} from '../shared/sessionId';
import {parseSend} from '../../features/composer/shared/wiring';
import {fitsTileEventBudget, MAX_TILE_EVENT_BYTES} from '../../features/user-tiles/shared/wiring';
import type {LayoutState, Tile} from '../../features/tiling/shared/api';
import {isTile, isUserTileDefinitionId, parseLayout, parseUserTileInstance, DETACHED_GESTURE_ACTIONS} from '../../features/tiling/shared/wiring';
import type {SessionLaunchChoices} from '../../features/session-controls/shared/api';
import {parseSessionLaunchChoices} from '../../features/session-controls/shared/wiring';
import {parseNoteProject} from '../../features/notes/shared/api';
import {isNoteRevision} from '../../features/notes/shared/wiring';
import {localImagePath} from '../../features/images/shared/api';
import {isMermaidPreviewSource} from '../../features/mermaid/shared/wiring';

const MAX_ANSWER_VALUES = 256;
const MAX_ANSWER_LENGTH = 1_048_576;
const MAX_USER_TILE_DEFINITIONS = 64;
const MAX_USER_TILE_DEFINITION_JSON = 6 * (MAX_USER_TILE_SOURCE_BYTES + MAX_USER_TILE_TITLE_BYTES) + 4_096;
const MAX_TILE_NODE_BYTES = 1_048_576;
const MAX_TILE_NODES = 2_000;
const MAX_TILE_NODE_DEPTH = 128;

export const MAX_LAYOUT_BYTES = 65_536;
export const RENDERER_URL_ARG = '--omgui-renderer-url=';
export const SOURCE_RENDERER_ARG = '--omgui-source-renderer';
export const SOURCE_RENDERER_CHANNEL = 'omgui:sourceRenderer';
export const SESSION_CHANGES_CHANNEL = 'omgui:sessionChanges';
export const NOTES_CLOSE_CHANNEL = 'omgui:notesCloseRequested';

export function isNotesCloseId(id: unknown): id is number {
  return typeof id === 'number' && Number.isSafeInteger(id) && id > 0;
}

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

function parseUserTileId(value: unknown): string {
  if (!isUserTileDefinitionId(value)) throw new TypeError('Invalid user tile definition ID');
  return value;
}

function isUserTileSource(value: unknown): value is string {
  return typeof value === 'string' && fitsUtf8(value, MAX_USER_TILE_SOURCE_BYTES) &&
    /\S/.test(value) && !/[\uD800-\uDFFF]/u.test(value);
}

function parseUserTilePreview([source, sessionRead]: readonly unknown[]): [string, boolean] {
  if (!isUserTileSource(source) || typeof sessionRead !== 'boolean') throw new TypeError('Invalid user tile preview');
  return [source, sessionRead];
}

function isCatalogRevision(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= 20 && !/[^0-9]/.test(value);
}

function isDefinitionRevision(value: unknown): value is string {
  return typeof value === 'string' && value.length === 64 && !/[^0-9a-f]/.test(value);
}

function parseUserTileTitle(title: unknown): string {
  if (typeof title !== 'string' || title.length > MAX_USER_TILE_TITLE_BYTES || /[\uD800-\uDFFF]/u.test(title)) {
    throw new TypeError('Invalid user tile definition');
  }
  const trimmed = title.trim();
  if (!trimmed || !fitsUtf8(trimmed, MAX_USER_TILE_TITLE_BYTES)) throw new TypeError('Invalid user tile definition');
  return trimmed;
}

function parseUserTileInput(value: Record<string, unknown>): UserTileInput {
  const { id, title, source, sessionRead } = value;
  if (!isUserTileSource(source) || typeof sessionRead !== 'boolean') {
    throw new TypeError('Invalid user tile definition');
  }
  return { id: parseUserTileId(id), title: parseUserTileTitle(title), source, sessionRead };
}

function parseSaveUserTile(value: unknown): UserTileInput {
  if (!hasExactKeys(value, ['id', 'title', 'source', 'sessionRead'])) {
    throw new TypeError('Invalid user tile definition');
  }
  return parseUserTileInput(value);
}

function parseGrantUserTile([id, allow]: readonly unknown[]): [string, boolean] {
  if (typeof allow !== 'boolean') throw new TypeError('Invalid user tile permission');
  return [parseUserTileId(id), allow];
}

function isEventText(value: unknown): value is string {
  return typeof value === 'string' && value.length <= MAX_TILE_EVENT_BYTES && !/[\uD800-\uDFFF]/u.test(value);
}

function isTileEventValue(kind: unknown, value: unknown): kind is TileEvent['kind'] {
  switch (kind) {
    case 'press': return value === null;
    case 'toggle': return typeof value === 'boolean';
    case 'change': return isEventText(value) || (typeof value === 'number' && Number.isFinite(value));
    case 'submit':
    case 'select': return isEventText(value);
    case 'sort': return hasExactKeys(value, ['column', 'desc']) && isEventText(value.column) && typeof value.desc === 'boolean';
    case 'expand': return hasExactKeys(value, ['id', 'open']) && isEventText(value.id) && typeof value.open === 'boolean';
    default: return false;
  }
}

function parseTileEvent(event: unknown): TileEvent | null {
  if (event === null) return null;
  if (hasExactKeys(event, ['kind', 'id', 'value'])) {
    const { kind, id, value } = event;
    if (isEventText(id) && isTileEventValue(kind, value)) {
      const parsed = { kind, id, value };
      if (fitsTileEventBudget(parsed)) return parsed;
    }
  }
  throw new TypeError('Invalid user tile event');
}

function parseRunUserTile([instance, session, event, revision]: readonly unknown[]): [string, string | null, TileEvent | null, string] {
  if (typeof instance !== 'string' || !parseUserTileInstance(instance)) throw new TypeError('Invalid user tile instance');
  if (!isDefinitionRevision(revision)) throw new TypeError('Invalid user tile revision');
  return [instance, session === null ? null : parseSessionId(session), parseTileEvent(event), revision];
}

function parseSaveProjectNote([project, revision, text, shared]: readonly unknown[]): [string, string, string, boolean] {
  if (!isNoteRevision(revision) || typeof text !== 'string' || /[\uD800-\uDFFF]/u.test(text) || typeof shared !== 'boolean') {
    throw new TypeError('Invalid project note edit');
  }
  return [parseNoteProject(project), revision, text, shared];
}

function parseSessionImage([id, destination]: readonly unknown[]): [string, string] {
  if (typeof destination !== 'string') throw new TypeError('Invalid local image reference');
  const path = localImagePath(destination, process.platform === 'win32');
  if (path === 'unsupported' || path === 'disallowed') throw new TypeError('Invalid local image reference');
  return [parseSessionId(id), destination];
}

function parseDeliveryReceipt([id, receipt]: readonly unknown[]): [string, string] {
  if (typeof receipt !== 'string' || !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(receipt)) {
    throw new TypeError('Invalid delivery receipt');
  }
  return [parseSessionId(id), receipt];
}

type BridgeChannels = 'toggleFastRefresh' | 'sessionChangesSnapshot' | 'detachedGesture' | 'notesCloseReady' | 'authorizeTileWindow';
type CoreApi = Omit<AsyncApi, keyof FeatureApi>;
const request = requestsFor<CoreApi & Record<BridgeChannels, unknown>>();

export const requests = {
  listSessions: request('listSessions', 0, () => []),
  listSessionPins: request('listSessionPins', 0, () => []),
  setSessionPinned: request('setSessionPinned', 2, ([id, pinned]) => {
    if (typeof pinned !== 'boolean') throw new TypeError('Invalid session pin state');
    return [parseSessionId(id), pinned];
  }),
  listProjectPins: request('listProjectPins', 0, () => []),
  setProjectPinned: request('setProjectPinned', 2, ([project, pinned]) => {
    if (typeof pinned !== 'boolean') throw new TypeError('Invalid project pin state');
    return [parseNoteProject(project), pinned];
  }),
  renameProject: request('renameProject', 2, ([from, to]) => [parseNoteProject(from), parseNoteProject(to)]),
  deleteProject: request('deleteProject', 1, ([project]) => [parseNoteProject(project)]),
  renameSession: request('renameSession', 2, ([id, value]) => {
    const title = typeof value === 'string' ? value.trim() : '';
    if (!title || /[\p{Cc}\uD800-\uDFFF]/u.test(title) || !fitsUtf8(title, 4096)) {
      throw new TypeError('Invalid session title');
    }
    return [parseSessionId(id), title];
  }),
  moveSession: request('moveSession', 2, ([id, project]) =>
    [parseSessionId(id), project === null ? null : parseNoteProject(project)]),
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
  harnesses: {channel: 'omgui:harnesses', parse(args: readonly unknown[]): [target?: 'omp2'] {
    if (args.length === 0) return [];
    if (args.length === 1 && args[0] === 'omp2') return ['omp2'];
    throw new TypeError("harnesses expects no arguments or 'omp2'");
  }},
  startSession: {channel: 'omgui:startSession', parse(args: readonly unknown[]): [string, SessionLaunchChoices?, string?] {
    if (args.length < 1 || args.length > 3) throw new TypeError('startSession expects a harness, optional launch choices and optional project');
    const harness = parseHarnessId(args[0]);
    const choices = args[1] === undefined ? undefined : parseSessionLaunchChoices(args[1]);
    if (args[2] !== undefined) return [harness, choices, parseNoteProject(args[2])];
    return choices === undefined ? [harness] : [harness, choices];
  }},
  reconnectSession: request('reconnectSession', 1, ([id]) => [parseSessionId(id)]),
  send: { channel: 'omgui:send', parse: parseSend },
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
  userTiles: request('userTiles', 1, ([revision]) => {
    if (revision !== null && !isCatalogRevision(revision)) throw new TypeError('Invalid user tile catalog revision');
    return [revision];
  }),
  userTilePreview: request('userTilePreview', 2, parseUserTilePreview),
  saveUserTile: request('saveUserTile', 1, ([definition]) => [parseSaveUserTile(definition)]),
  grantUserTile: request('grantUserTile', 2, parseGrantUserTile),
  runUserTile: request('runUserTile', 4, parseRunUserTile),
  probeSessionImage: request('probeSessionImage', 2, parseSessionImage),
  readSessionImage: request('readSessionImage', 2, parseSessionImage),
  listNoteProjects: request('listNoteProjects', 0, () => []),
  chooseNoteProject: request('chooseNoteProject', 0, () => []),
  loadProjectNote: request('loadProjectNote', 1, ([project]) => [parseNoteProject(project)]),
  saveProjectNote: request('saveProjectNote', 4, parseSaveProjectNote),
  answerNotesClose: request('answerNotesClose', 2, ([id, answer]) => {
    if (!isNotesCloseId(id) || (answer !== 'prompt' && answer !== 'allow' && answer !== 'cancel')) {
      throw new TypeError('Invalid notes close answer');
    }
    return [id, answer];
  }),
} satisfies Channels<CoreApi>;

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
} satisfies {[K in BridgeChannels]: Request<unknown[], K>};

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

function parseUserTileDefinition(value: unknown): UserTileDef {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) {
    throw new TypeError('Invalid native user tile definition');
  }
  const definition = value as Record<string, unknown>;
  const { multiple, granted, revision } = definition;
  if (typeof multiple !== 'boolean' || typeof granted !== 'boolean' || !isDefinitionRevision(revision)) {
    throw new TypeError('Invalid native user tile definition');
  }
  return { ...parseUserTileInput(definition), multiple, granted, revision };
}

function parseUnavailableUserTile(value: unknown): UnavailableUserTile {
  const invalid = 'Invalid unavailable user tile';
  if (!hasExactKeys(value, ['id', 'title', 'scriptPath'])) throw new TypeError(invalid);
  const {id, title, scriptPath} = value;
  const prefix = 'scripts/';
  if (typeof scriptPath !== 'string' || !fitsUtf8(scriptPath, prefix.length + 1_024) ||
      !scriptPath.startsWith(prefix) || !/\.rhai$/i.test(scriptPath) || /[<>:\\|?*"\p{Cc}\p{Cs}]/u.test(scriptPath) ||
      scriptPath.slice(prefix.length).split('/').some(part => !part || /[. ]$/.test(part))) throw new TypeError(invalid);
  return {id: parseUserTileId(id), title: parseUserTileTitle(title), scriptPath};
}

export function parseUserTiles(json: string): UserTileCatalog {
  const invalid = () => new TypeError('Invalid native user tile catalog');
  if (json.length > MAX_USER_TILE_DEFINITIONS * (MAX_USER_TILE_DEFINITION_JSON + 6_200)) throw invalid();
  const catalog: unknown = JSON.parse(json);
  if (!hasExactKeys(catalog, ['revision', 'definitions', 'unavailable', 'notices'])) throw invalid();
  const { revision, definitions, unavailable, notices } = catalog;
  if (!isCatalogRevision(revision) || !Array.isArray(definitions) || !Array.isArray(unavailable) ||
      definitions.length + unavailable.length > MAX_USER_TILE_DEFINITIONS ||
      !Array.isArray(notices) || notices.length > MAX_USER_TILE_DEFINITIONS ||
      !notices.every(notice => typeof notice === 'string' && fitsUtf8(notice, 1_024))) throw invalid();
  return {revision, definitions: definitions.map(parseUserTileDefinition), unavailable: unavailable.map(parseUnavailableUserTile), notices};
}

export function parseUserTileReview(json: string): UserTileDef {
  if (json.length > MAX_USER_TILE_DEFINITION_JSON) throw new TypeError('Invalid native user tile review');
  return parseUserTileDefinition(JSON.parse(json));
}

export function parseTileNode(json: string): TileNode {
  if (!fitsUtf8(json, MAX_TILE_NODE_BYTES)) throw new TypeError('Invalid user tile view');
  const root: unknown = JSON.parse(json);
  let count = 0;
  function check(node: unknown, depth: number): node is TileNode {
    if (++count > MAX_TILE_NODES || depth > MAX_TILE_NODE_DEPTH ||
        node === null || typeof node !== 'object' || Array.isArray(node)) return false;
    const { type, id, props, children } = node as Record<string, unknown>;
    if (typeof type !== 'string' || !type || (id !== undefined && typeof id !== 'string') ||
        (props !== undefined && (props === null || typeof props !== 'object' || Array.isArray(props)))) return false;
    for (const key in node) {
      if (key !== 'type' && key !== 'id' && key !== 'props' && key !== 'children') return false;
    }
    return children === undefined || (Array.isArray(children) &&
      children.length <= MAX_TILE_NODES - count && children.every(child => check(child, depth + 1)));
  }
  if (!check(root, 0)) throw new TypeError('Invalid user tile view');
  return root;
}

declare module '../shared/features' {
  interface IpcRegistry {
    features: typeof features;
    requests: typeof requests;
    bridgeRequests: typeof bridgeRequests;
  }
}
