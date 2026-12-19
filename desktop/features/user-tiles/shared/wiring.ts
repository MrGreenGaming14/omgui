import {requestsFor} from '../../../app/shared/request';
import {parseSessionId} from '../../../app/shared/sessionId';
import {fitsUtf8, hasExactKeys} from '../../../app/shared/validation';
import {isUserTileDefinitionId, parseUserTileInstance, tilePermissions} from './api';
import {fitsTileEventBudget, MAX_TILE_EVENT_BYTES} from './tileEvent';
import {
  MAX_USER_TILE_SOURCE_BYTES, MAX_USER_TILE_TITLE_BYTES,
  type TileEvent, type UnavailableUserTile, type UserTileCatalog,
  type UserTileDef, type UserTileInput, type UserTilesApi,
} from './api';

const MAX_USER_TILE_DEFINITIONS = 64;
const MAX_USER_TILE_DEFINITION_JSON = 6 * (MAX_USER_TILE_SOURCE_BYTES + MAX_USER_TILE_TITLE_BYTES) + 4_096;
function parseUserTileId(value: unknown): string {
  if (!isUserTileDefinitionId(value)) throw new TypeError('Invalid user tile definition ID');
  return value;
}

function isUserTileSource(value: unknown): value is string {
  return typeof value === 'string' && fitsUtf8(value, MAX_USER_TILE_SOURCE_BYTES) &&
    /\S/.test(value) && !/[\uD800-\uDFFF]/u.test(value);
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
  if (!hasExactKeys(value, ['id', 'title', 'source', 'sessionRead'], 'permissions')) {
    throw new TypeError('Invalid user tile definition');
  }
  const input = parseUserTileInput(value);
  const {permissions} = value;
  if (permissions === undefined) return input;
  if (!Array.isArray(permissions) || permissions.length > tilePermissions.length ||
      !permissions.every(cap => tilePermissions.some(([name]) => name === cap)) || new Set(permissions).size !== permissions.length) {
    throw new TypeError('Invalid tile permissions');
  }
  return {...input, permissions};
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

export function parseTileEvent(event: unknown): TileEvent | null {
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

function checkInstance(instance: unknown, revision: unknown): [string, string] {
  if (typeof instance !== 'string' || !parseUserTileInstance(instance)) throw new TypeError('Invalid user tile instance');
  if (!isDefinitionRevision(revision)) throw new TypeError('Invalid user tile revision');
  return [instance, revision];
}

function parseUserTileDefinition(value: unknown): UserTileDef {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) {
    throw new TypeError('Invalid native user tile definition');
  }
  const definition = value as Record<string, unknown>;
  const { multiple, granted, revision, outdated } = definition;
  const manifest = definition.manifest as UserTileDef['manifest'];
  const tiles = manifest?.contributes?.tiles;
  if (manifest?.manifest !== 1 || !/^[a-z][a-z0-9-]{1,31}$/.test(manifest.id) ||
      !['local', 'imported'].includes(manifest.trust) || manifest.entry?.runtime !== 'js' ||
      !Array.isArray(manifest.permissions) || tiles?.length !== 1 || tiles[0]?.view?.kind !== 'tree' ||
      tiles[0].view.entry !== manifest.entry.main || tiles[0].id !== manifest.id) {
    throw new TypeError('Invalid native tile extension manifest');
  }
  if (typeof outdated !== 'boolean' || typeof multiple !== 'boolean' || typeof granted !== 'boolean' || !isDefinitionRevision(revision)) {
    throw new TypeError('Invalid native user tile definition');
  }
  return { ...parseUserTileInput(definition), manifest, outdated, multiple, granted, revision };
}

function parseUnavailableUserTile(value: unknown): UnavailableUserTile {
  const invalid = 'Invalid unavailable user tile';
  if (!hasExactKeys(value, ['id', 'title', 'scriptPath'])) throw new TypeError(invalid);
  const {id, title, scriptPath} = value;
  const prefix = 'scripts/';
  if (typeof scriptPath !== 'string' || !fitsUtf8(scriptPath, prefix.length + 1_024) ||
      !scriptPath.startsWith(prefix) || !/\.(?:rhai|ts|js)$/i.test(scriptPath) || /[<>:\\|?*"\p{Cc}\p{Cs}]/u.test(scriptPath) ||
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

const request = requestsFor<UserTilesApi>({gesture: {
  userTileAction: 'Running a tile command requires a user gesture.',
  userTilePermissions: 'Changing extension permissions requires a user gesture.',
}});

export const userTilesRequests = {
  userTileRpc: request('userTileRpc', 3, ([instance, revision, frame]) => {
    if (typeof frame !== 'string' || !fitsUtf8(frame, 1 << 20)) throw new TypeError('Invalid tile RPC');
    return [...checkInstance(instance, revision), frame];
  }),
  userTileAction: request('userTileAction', 4, ([instance, revision, session, cmd]) => {
    if (typeof cmd !== 'string' || !cmd.trim() || !fitsUtf8(cmd, 4096) || /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(cmd)) {
      throw new TypeError('Invalid tile command');
    }
    return [...checkInstance(instance, revision), parseSessionId(session), cmd];
  }),
  userTilePermissions: request('userTilePermissions', 3, ([id, revision, grant]) => {
    if (!isDefinitionRevision(revision) || typeof grant !== 'boolean') throw new TypeError('Invalid extension permission');
    return [parseUserTileId(id), revision, grant];
  }),
  userTiles: request('userTiles', 1, ([revision]) => {
    if (revision !== null && !isCatalogRevision(revision)) throw new TypeError('Invalid user tile catalog revision');
    return [revision];
  }),
  saveUserTile: request('saveUserTile', 1, ([definition]) => [parseSaveUserTile(definition)]),
  grantUserTile: request('grantUserTile', 2, parseGrantUserTile),
  userTileState: request('userTileState', 3, ([instance, revision, session]) =>
    [...checkInstance(instance, revision), session === null ? null : parseSessionId(session)]),
  persistUserTile: request('persistUserTile', 3, ([instance, revision, value]) => {
    if (typeof value !== 'string' || !fitsUtf8(value, 16_384)) throw new TypeError('Invalid user tile state');
    return [...checkInstance(instance, revision), value];
  }),
};
