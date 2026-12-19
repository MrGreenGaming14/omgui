export type ExtensionTrust = 'bundled' | 'trusted' | 'local' | 'imported';
export type Capability = 'ui' | 'sessions.read' | 'sessions.spawn' | 'sessions.send' | 'sessions.notice' |
  'tools.register' | 'commands.register' | 'storage.extension' | 'exec.gated';
export type SlotPoint = 'chat.reviewBanner' | 'transcript.notice' | 'composer.accessory' | 'decisions.accessory';
export interface ExtensionTile {
  id: string;
  title: string;
  icon?: string;
  lifecycle?: string;
  view: {kind: 'builtin' | 'tree' | 'frame'; entry: string};
}
export interface GatedAction {action: string; tiles: readonly string[]; surfaces: readonly string[]}
export interface Contributions {
  tiles?: readonly ExtensionTile[];
  slots?: readonly {slot: SlotPoint; id: string}[];
  notices?: readonly {role: string; label: string}[];
  commands?: readonly {name: string; aliases?: readonly string[]; match: 'slash' | 'leadingKeyword'; description: string}[];
  tools?: readonly {name: string; description: string; inputSchema: unknown; readOnly: boolean; destructive: boolean}[];
  settings?: {schema: unknown; scopes: readonly ('user' | 'session')[]};
  gatedActions?: readonly GatedAction[];
}
export interface ExtensionManifest {
  manifest: 1;
  id: string;
  version: string;
  title: string;
  trust: ExtensionTrust;
  enabledByDefault: boolean;
  permissions: readonly Capability[];
  contributes: Contributions;
  entry: {runtime: 'native' | 'js'; main: string};
}

declare const registered: unique symbol;
export type ExtensionTileId = string & {readonly [registered]: true};
type NoticeLabel = (text: string) => string;

export class ExtensionRegistry {
  private readonly manifests = new Map<string, ExtensionManifest>();
  private readonly enabled = new Set<string>();
  private readonly tiles = new Map<string, {owner: string; tile: ExtensionTile}>();
  private readonly notices = new Map<string, {owner: string; label: NoticeLabel}>();
  private readonly actions = new Map<string, {owner: string; gate: GatedAction}>();
  private readonly listeners = new Set<() => void>();
  private revision = 0;
  readonly snapshot = () => this.revision;
  readonly subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  private changed() {
    this.revision++;
    for (const listener of this.listeners) listener();
  }

  register(manifest: ExtensionManifest, reservedTiles: readonly string[]) {
    const {id, trust, contributes: {tiles = [], slots = [], notices = [], gatedActions = []}} = manifest;
    if (manifest.manifest !== 1 || !/^[a-z][a-z0-9-]{1,31}$/.test(id) || this.manifests.has(id)) {
      throw new Error(`Invalid or duplicate extension: ${id}`);
    }
    if (manifest.entry.runtime === 'native' && trust !== 'bundled') throw new Error('Native extensions must be bundled');
    const names = new Set<string>();
    function checkName(name: string) {
      if ((name !== id && !(name.startsWith(id + '.') && /^[a-zA-Z0-9_-]+$/.test(name.slice(id.length + 1)))) || names.has(name)) {
        throw new Error(`Invalid or duplicate contribution: ${name}`);
      }
      names.add(name);
    }
    for (const tile of tiles) {
      checkName(tile.id);
      if (reservedTiles.includes(tile.id) || this.tiles.has(tile.id)) throw new Error(`Reserved tile: ${tile.id}`);
      if (tile.view.kind === 'builtin' && trust !== 'bundled') throw new Error('Builtin views must be bundled');
      if (tile.view.kind === 'frame' && trust !== 'bundled' && trust !== 'trusted') throw new Error('Frames require trust');
    }
    for (const slot of slots) checkName(slot.id);
    const roles = new Set<string>();
    for (const {role} of notices) {
      if ((role !== id && !role.startsWith(id + '.')) || roles.has(role) || this.notices.has(role) ||
          ['user', 'assistant', 'system', 'tool', 'reasoning', 'irc'].includes(role)) throw new Error(`Reserved notice: ${role}`);
      roles.add(role);
    }
    const actions = new Set<string>();
    for (const gate of gatedActions) {
      if (!gate.action || (trust !== 'bundled' && !gate.action.startsWith(id + '.')) ||
          this.actions.has(gate.action) || actions.has(gate.action) ||
          gate.tiles.some(tile => !tiles.some(item => item.id === tile)) ||
          gate.surfaces.some(surface => !reservedTiles.includes(surface))) throw new Error(`Invalid gated action: ${gate.action}`);
      actions.add(gate.action);
    }
    this.manifests.set(id, manifest);
    if (manifest.enabledByDefault) this.enabled.add(id);
    for (const tile of tiles) this.tiles.set(tile.id, {owner: id, tile});
    for (const {role, label} of notices) this.notices.set(role, {owner: id, label: () => label});
    for (const gate of gatedActions) this.actions.set(gate.action, {owner: id, gate});
    this.changed();
  }

  setEnabled(id: string, value: boolean) {
    if (!this.manifests.has(id)) throw new Error(`Unknown extension: ${id}`);
    if (this.enabled.has(id) === value) return;
    if (value) this.enabled.add(id);
    else this.enabled.delete(id);
    this.changed();
  }

  isEnabled(id: string) { return this.enabled.has(id); }
  get(id: string) { return this.manifests.get(id); }
  all() { return this.manifests.values(); }
  tileIds() { return this.tiles.keys() as IterableIterator<ExtensionTileId>; }
  tile(id: string) { return this.tiles.get(id); }
  registerNoticeLabel(owner: string, role: string, label: NoticeLabel) {
    const notice = this.notices.get(role);
    if (!notice || notice.owner !== owner) throw new Error('Undeclared notice: ' + role);
    notice.label = label;
  }
  notice(role: string) {
    const notice = this.notices.get(role);
    return notice && this.enabled.has(notice.owner) ? notice.label : undefined;
  }
  *slots(point: SlotPoint) {
    for (const manifest of this.manifests.values()) {
      if (!this.enabled.has(manifest.id)) continue;
      for (const slot of manifest.contributes.slots ?? []) if (slot.slot === point) yield slot;
    }
  }
  isGatedAction(action: string) {
    const entry = this.actions.get(action);
    return !!entry && this.enabled.has(entry.owner);
  }
  allowsDetachedGesture(tile: string, action: string) {
    const entry = this.actions.get(action);
    return !!entry && this.enabled.has(entry.owner) && (entry.gate.tiles.includes(tile) || entry.gate.surfaces.includes(tile));
  }
  requireGesture(owner: string, action: string, hasGesture: (name: string) => boolean) {
    if (!this.enabled.has(owner) || this.actions.get(action)?.owner !== owner || !hasGesture(action)) {
      throw new Error(`Action ${action} requires an enabled extension and a user gesture.`);
    }
  }
}

export const extensionRegistry = new ExtensionRegistry();

type NoParams = Record<string, never>;
type Session = {session: string};
type SessionMessage = Session & {text: string; context?: string | null; by: string; request?: string | null; steer?: boolean};
type BoardJoin = {root: string; label: string};
type SessionEvent = Session & (
  | {kind: 'loaded' | 'closed' | 'turnStarted' | 'decisionAnswered' | 'ready'}
  | {kind: 'turnEnded'; turn: number; status: string}
  | {kind: 'decisionWaiting'; decision: number}
  | {kind: 'launchSettled'; started: boolean; by: string; boardJoin: BoardJoin | null}
  | {kind: 'delivered'; request: string; outcome: 'sent' | 'queued' | 'blocked' | 'rejected' | 'uncertain'}
  | {kind: 'nativeWorker'; attempt: string; status: unknown}
);

export interface ExtensionRpcParams {
  initialize: {protocol: 1; manifest: ExtensionManifest; grants: readonly Capability[]; settings: unknown};
  activate: NoParams;
  deactivate: NoParams;
  'tool/call': {name: string; args: unknown; ctx: Session & {caller: string | null; parent: string | null}};
  'command/run': Session & {name: string; args: string; text: string; origin: string};
  'session/event': SessionEvent;
  'ui/action': {tile: string; action: string; payload: unknown; gesture: boolean};
  'settings/changed': {settings: unknown};
  'storage/changed': {path: string};
}

export interface HostRpcParams {
  'sessions.list': NoParams;
  'sessions.read': Session;
  'sessions.ancestors': Session;
  'sessions.access': Session;
  'sessions.targets': Session & {probe?: string | null};
  'sessions.capacity': Session & {harness: string};
  'sessions.spawn': Session & {args: unknown; by: string; boardJoin?: BoardJoin | null; native?: boolean};
  'sessions.recover': Session;
  'sessions.send': SessionMessage;
  'sessions.interrupt': Session & {close?: boolean};
  'sessions.notice': SessionMessage;
  'sessions.digest': Session & {context: string};
  'sessions.subscribe': {session?: string | null};
  'storage.kv.get': {key: string};
  'storage.kv.set': {key: string; value: unknown};
  'storage.kv.delete': {key: string};
  'storage.files.read': {path: string};
  'storage.files.write': {path: string; content: string};
  'storage.files.list': {path: string};
  'storage.files.watch': {path: string};
  'ui.pushState': {tile: string; state: unknown};
  'approval.request': Session & {action: unknown};
  'approval.answer': Session & {decision: number; answer: unknown};
  'exec.request': Session & {invocation: unknown; review: string};
  'exec.cancel': {request: string};
  log: {message: string};
}

export type RpcRequest<Methods> = {
  [K in keyof Methods]: {jsonrpc: '2.0'; id: number; method: K; params: Methods[K]};
}[keyof Methods];
export type RpcResponse = {jsonrpc: '2.0'; id: number} & (
  | {result: unknown; error?: never}
  | {error: {code: number; message: string}; result?: never}
);

export function rpcResult(request: RpcRequest<HostRpcParams> | RpcRequest<ExtensionRpcParams>, response: RpcResponse) {
  if (response.jsonrpc !== '2.0' || response.id !== request.id) throw new Error('Mismatched RPC response');
  if (response.error) throw new Error(response.error.message);
  return response.result;
}

export interface ExtensionRpcParams {
  'host/event': Session & {event: string; data: unknown};
}

export interface HostRpcParams {
  'storage.mount': NoParams;
  'storage.changed': {path: string};
  'settings.write': {settings: unknown};
  'sessions.context': Session;
  'sessions.agents': Session & {source?: string | null};
  'sessions.policy': Session & {access: string; paused: string[]};
  'sessions.awaiting': Session & {waiting: boolean};
  'sessions.admit': Session & {request: string; program: boolean};
  'sessions.withdraw': {request: string};
  'sessions.native': Session & {operation: string; args: unknown};
  'approval.card': Session & {request: string; card: unknown};
  'host.id': NoParams;
  'host.notify': {message: string};
}

export interface ExtensionState {
  manifest: ExtensionManifest;
  revision: string;
  enabled: boolean;
  approved: boolean;
  granted: Capability[];
}

export type ExtensionChange = 'enable' | 'disable' | 'approve' | 'revoke';
export interface ExtensionSettingsApi {
  extensionList(): Promise<ExtensionState[]>;
  extensionChange(id: string, revision: string, change: ExtensionChange): Promise<ExtensionState>;
  extensionFrameAction(tile: string, action: string, payload: string): Promise<unknown>;
}

export const EXTENSIONS_CHANGED = 'omgui-extensions-changed';

export function applyExtensionStates(states: readonly ExtensionState[]) {
  for (const {manifest, enabled} of states) {
    if (extensionRegistry.get(manifest.id)) extensionRegistry.setEnabled(manifest.id, enabled);
  }
}

export function frameURL(manifest: ExtensionManifest, tile: string): string | undefined {
  if (manifest.trust !== 'bundled' && manifest.trust !== 'trusted') return;
  const view = manifest.contributes.tiles?.find(item => item.id === tile)?.view;
  if (view?.kind !== 'frame' || !view.entry.split('/').every(part => /^[a-zA-Z0-9_-][a-zA-Z0-9_.-]*$/.test(part))) return;
  return `omgui-frame://${manifest.id}/${view.entry}`;
}

export function frameActionOwner(tile: string, action: string, registry = extensionRegistry) {
  const owner = registry.tile(tile)?.owner;
  const manifest = owner && registry.get(owner);
  if (!manifest || !registry.isEnabled(manifest.id) || !frameURL(manifest, tile) ||
      !manifest.contributes.gatedActions?.some(gate => gate.action === action && gate.tiles.includes(tile))) {
    throw new Error('Undeclared or disabled extension frame action');
  }
  return manifest.id;
}
