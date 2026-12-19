import type {Permission, StatusLine, PeersNode, PeersTailscale, FolderEntry, PeersScreen, PeersSnapshot, GrantRequest} from './api';
import {text, int, type Json, record, flag, isInt} from '../../../app/shared/validation';
import {parseSessionId} from '../../../app/shared/sessionId';

export const PEERS_REFRESH_MS = 2_000;
export const REMOTE_SESSION_REFRESH_MS = 1_000;

export const MAX_TEXT = 4_096;
const MAX_ROWS = 4_096;
export const MAX_KEY = 128;
export const MAX_FILE_TEXT = 16 * 1024 * 1024;
export const MAX_GRANT_HOURS = 24 * 365 * 10;
export const PERMISSIONS: readonly Permission[] = ['view', 'suggest', 'drive', 'fork'];

export const CHOSEN_FOLDER = 'folder';

function optionalText(value: unknown, label: string): string | null {
  return value === null || value === undefined ? null : text(value, label);
}

function count(value: unknown, label: string): number {
  return int(value, 0, Number.MAX_SAFE_INTEGER, label);
}

export function oneOf<T extends string>(value: unknown, options: readonly T[], label: string): T {
  if (!options.includes(value as T)) throw new TypeError(`Invalid ${label}`);
  return value as T;
}

function rows<T>(value: unknown, label: string, parse: (row: Json) => T): T[] {
  if (!Array.isArray(value) || value.length > MAX_ROWS) throw new TypeError(`Invalid ${label}`);
  return value.map(row => parse(record(row, label)));
}

const tones = ['ok', 'warn', 'danger', 'faint'] as const;
const relations = ['current', 'behind', 'ahead', 'version unknown'] as const;

function statusLine(value: unknown, label: string): StatusLine {
  const row = record(value, label);
  return {text: text(row.text, label), tone: oneOf(row.tone, tones, label)};
}

function parseNode(value: unknown): PeersNode {
  const node = record(value, 'peer node');
  const startError = optionalText(node.startError, 'start error');
  const notice = optionalText(node.notice, 'peer notice');
  if (!flag(node.running, 'peer node state')) return {running: false, startError, notice};
  return {
    running: true, startError, notice,
    key: text(node.key, 'node key', MAX_KEY),
    name: text(node.name, 'node name'),
    appVersion: text(node.appVersion, 'app version'),
    keySource: text(node.keySource, 'key source'),
    endpoint: statusLine(node.endpoint, 'endpoint'),
    lan: statusLine(node.lan, 'LAN discovery'),
    listening: flag(node.listening, 'endpoint state'),
  };
}

function parseTailscale(value: unknown): PeersTailscale {
  const ts = record(value, 'Tailscale');
  const builtin = record(ts.builtin, 'built-in Tailscale');
  return {
    mode: oneOf(ts.mode, ['off', 'system', 'builtin'] as const, 'Tailscale mode'),
    hostname: text(ts.hostname, 'Tailscale hostname'),
    sshRouting: flag(ts.sshRouting, 'Tailscale SSH routing'),
    applying: flag(ts.applying, 'Tailscale state'),
    notice: optionalText(ts.notice, 'Tailscale notice'),
    systemDetected: flag(ts.systemDetected, 'Tailscale detection'),
    ready: flag(ts.ready, 'Tailscale readiness'),
    builtin: {
      ...statusLine(builtin, 'built-in Tailscale'),
      state: oneOf(builtin.state, ['stopped', 'starting', 'needs_login', 'running', 'error'] as const, 'built-in Tailscale state'),
      hasAuthUrl: flag(builtin.hasAuthUrl, 'Tailscale login'),
    },
    system: statusLine(ts.system, 'system Tailscale'),
    systemOff: ts.systemOff === undefined ? true : flag(ts.systemOff, 'system Tailscale'),
  };
}

function parseEntry(row: Json): FolderEntry {
  return {name: text(row.name, 'folder entry'), dir: flag(row.dir, 'folder entry'), size: count(row.size, 'folder entry size')};
}

function parseScreen(value: unknown): PeersScreen {
  const screen = record(value, 'Peers screen');
  switch (screen.kind) {
    case 'panel': return {kind: 'panel'};
    case 'folder': {
      const file = screen.file === null || screen.file === undefined ? null : record(screen.file, 'open file');
      return {
        kind: 'folder',
        id: screenId(screen.id, 'folder screen'),
        peer: text(screen.peer, 'folder peer', MAX_KEY),
        peerName: text(screen.peerName, 'folder peer name'),
        folder: text(screen.folder, 'shared folder'),
        canWrite: flag(screen.canWrite, 'folder access'),
        path: text(screen.path, 'folder path'),
        entries: rows(screen.entries, 'folder entries', parseEntry),
        file: file && {path: text(file.path, 'file path'), size: count(file.size, 'file size'), binary: flag(file.binary, 'file kind')},
      };
    }
    case 'remote': return {
      kind: 'remote',
      id: screenId(screen.id, 'remote screen'),
      peer: text(screen.peer, 'remote peer', MAX_KEY),
      peerName: text(screen.peerName, 'remote peer name'),
      session: text(screen.session, 'remote session'),
      title: text(screen.title, 'remote session title'),
      canDrive: flag(screen.canDrive, 'remote access'),
      canFork: flag(screen.canFork, 'remote access'),
      notice: optionalText(screen.notice, 'remote notice'),
    };
    default: throw new TypeError('Invalid Peers screen');
  }
}

export function screenId(value: unknown, label = 'Peers screen'): string {
  if (typeof value !== 'string' || !/^[1-9][0-9]{0,19}$/.test(value)) throw new TypeError(`Invalid ${label}`);
  return value;
}

function parsePermissions(value: unknown): Permission[] {
  if (!Array.isArray(value) || value.length > PERMISSIONS.length) throw new TypeError('Invalid resource permissions');
  return value.map(permission => oneOf(permission, PERMISSIONS, 'permission'));
}

function parseSnapshotValue(value: unknown): PeersSnapshot {
  const snapshot = record(value, 'peers snapshot');
  return {
    now: count(snapshot.now, 'peers clock'),
    node: parseNode(snapshot.node),
    tailscale: parseTailscale(snapshot.tailscale),
    peers: rows(snapshot.peers, 'peers', row => ({
      key: text(row.key, 'peer key', MAX_KEY), name: text(row.name, 'peer name'), source: text(row.source, 'peer source'),
      online: flag(row.online, 'peer presence'),
      lastSeenMs: row.lastSeenMs === null || row.lastSeenMs === undefined ? null : count(row.lastSeenMs, 'peer last seen'),
      lastSeen: text(row.lastSeen, 'peer last seen'), appVersion: text(row.appVersion, 'peer version'),
      relation: oneOf(row.relation, relations, 'peer version'), transport: text(row.transport, 'peer transport'),
      protocol: text(row.protocol, 'peer protocol'), hasAddress: flag(row.hasAddress, 'peer address'),
    })),
    nearby: rows(snapshot.nearby, 'nearby peers', row => ({
      key: text(row.key, 'peer key', MAX_KEY), name: text(row.name, 'peer name'), source: text(row.source, 'peer source'),
      seenMs: count(row.seenMs, 'peer last seen'), lastSeen: text(row.lastSeen, 'peer last seen'),
      appVersion: text(row.appVersion, 'peer version'), relation: oneOf(row.relation, relations, 'peer version'),
    })),
    remoteSessions: rows(snapshot.remoteSessions, 'shared sessions', row => ({
      peer: text(row.peer, 'session peer', MAX_KEY), peerName: text(row.peerName, 'session peer name'),
      id: text(row.id, 'session id'), title: text(row.title, 'session title'), harness: text(row.harness, 'session harness'),
      access: text(row.access, 'session access'), canDrive: flag(row.canDrive, 'session access'),
      canFork: flag(row.canFork, 'session access'), online: flag(row.online, 'peer presence'),
    })),
    sharedFolders: rows(snapshot.sharedFolders, 'shared folders', row => ({
      peer: text(row.peer, 'folder peer', MAX_KEY), peerName: text(row.peerName, 'folder peer name'),
      path: text(row.path, 'shared folder'), canWrite: flag(row.canWrite, 'folder access'), online: flag(row.online, 'peer presence'),
    })),
    grants: rows(snapshot.grants, 'grants', row => ({
      id: text(row.id, 'grant id', MAX_KEY), peer: text(row.peer, 'grant peer', MAX_KEY), peerName: text(row.peerName, 'grant peer name'),
      direction: oneOf(row.direction, ['given', 'received'] as const, 'grant direction'),
      summary: text(row.summary, 'grant summary'), reshare: flag(row.reshare, 'grant re-share'), ended: flag(row.ended, 'grant state'),
    })),
    resources: rows(snapshot.resources, 'resources', row => ({
      key: text(row.key, 'resource'), label: text(row.label, 'resource label'),
      permissions: parsePermissions(row.permissions),
      initial: oneOf(row.initial, PERMISSIONS, 'permission'),
      prompt: flag(row.prompt, 'resource kind'), ssh: flag(row.ssh, 'resource kind'),
    })),
    screen: parseScreen(snapshot.screen),
  };
}

export function parsePeersSnapshot(json: string): PeersSnapshot {
  return parseSnapshotValue(JSON.parse(json));
}

export function parsePeersScan(json: string): {found: number; snapshot: PeersSnapshot} {
  const value = record(JSON.parse(json), 'Tailscale scan');
  return {found: count(value.found, 'Tailscale scan'), snapshot: parseSnapshotValue(value.snapshot)};
}

export function parsePeersFork(json: string): {sessionId: string; snapshot: PeersSnapshot} {
  const value = record(JSON.parse(json), 'fork result');
  return {sessionId: parseSessionId(value.sessionId), snapshot: parseSnapshotValue(value.snapshot)};
}

export function parseFolderFileText(value: unknown): string | null {
  return value === null || value === undefined ? null : text(value, 'file text', MAX_FILE_TEXT);
}

export function arg(value: unknown, label: string, max: number, {empty = false, trim = false} = {}): string {
  if (typeof value !== 'string' || value.length > max || /[\u0000-\u001f\u007f]/.test(value) ||
      (!empty && !(trim ? value.trim() : value))) {
    throw new TypeError(`Invalid ${label}`);
  }
  return value;
}

export function isPeerKeyShape(key: string): boolean {
  return /^(ed25519\/)?([0-9a-fA-F]{64}|[A-Za-z2-7]{52})$/.test(key.trim());
}

export function parsePeerKey(value: unknown): string {
  const key = arg(value, 'peer key', MAX_KEY, {trim: true}).trim();
  if (!isPeerKeyShape(key)) throw new TypeError('Invalid public key');
  return key;
}

export function parseFolderPath(value: unknown, {file = false} = {}): string {
  const path = arg(value, 'folder path', 1024, {empty: !file});
  if (path && (path.startsWith('/') || path.includes('\\') || path.split('/').some(part => !part || part === '.' || part === '..'))) {
    throw new TypeError('Invalid folder path');
  }
  return path;
}

export function parseGrantRequest(value: unknown): GrantRequest {
  const grant = record(value, 'grant');
  const keys = Object.keys(grant).sort().join();
  if (keys !== 'futureSessions,peer,permission,reshare,resource,sshConfirmed,ttlHours') throw new TypeError('Invalid grant');
  const ttlHours = grant.ttlHours;
  if (!isInt(ttlHours, 1, MAX_GRANT_HOURS)) {
    throw new TypeError('A grant lasts between 1 and 87600 hours');
  }
  return {
    peer: parsePeerKey(grant.peer),
    resource: arg(grant.resource, 'grant resource', MAX_TEXT),
    permission: oneOf(grant.permission, PERMISSIONS, 'permission'),
    ttlHours,
    reshare: flag(grant.reshare, 'grant re-share'),
    futureSessions: flag(grant.futureSessions, 'grant scope'),
    sshConfirmed: flag(grant.sshConfirmed, 'SSH confirmation'),
  };
}
