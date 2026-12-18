import {requestsFor} from '../../../app/shared/request';
import {parseSessionId} from '../../../app/shared/sessionId';
import {fitsUtf8, hasExactKeys} from '../../../app/shared/validation';
import {isUserTileDefinitionId, parseUserTileInstance} from '../../tiling/shared/api';
import {fitsTileEventBudget, MAX_TILE_EVENT_BYTES} from './tileEvent';
import {
  MAX_USER_TILE_SOURCE_BYTES, MAX_USER_TILE_TITLE_BYTES,
  type TileEvent, type TileNode, type UnavailableUserTile, type UserTileCatalog,
  type UserTileDef, type UserTileInput,
} from './api';

export interface UserTilesApi {
  userTiles(revision: string | null): Promise<UserTileCatalog | null>;
  userTilePreview(source: string, sessionRead: boolean): Promise<TileNode>;
  saveUserTile(definition: UserTileInput): Promise<void>;
  grantUserTile(id: string, allow: boolean): Promise<void>;
  runUserTile(instance: string, session: string | null, event: TileEvent | null, revision: string): Promise<TileNode>;
}

const MAX_USER_TILE_DEFINITIONS = 64;
const MAX_USER_TILE_DEFINITION_JSON = 6 * (MAX_USER_TILE_SOURCE_BYTES + MAX_USER_TILE_TITLE_BYTES) + 4_096;
const MAX_TILE_NODE_BYTES = 1_048_576;
const MAX_TILE_NODES = 2_000;
const MAX_TILE_NODE_DEPTH = 128;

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

const request = requestsFor<UserTilesApi>();

export const userTilesRequests = {
  userTiles: request('userTiles', 1, ([revision]) => {
    if (revision !== null && !isCatalogRevision(revision)) throw new TypeError('Invalid user tile catalog revision');
    return [revision];
  }),
  userTilePreview: request('userTilePreview', 2, parseUserTilePreview),
  saveUserTile: request('saveUserTile', 1, ([definition]) => [parseSaveUserTile(definition)]),
  grantUserTile: request('grantUserTile', 2, parseGrantUserTile),
  runUserTile: request('runUserTile', 4, parseRunUserTile),
};
