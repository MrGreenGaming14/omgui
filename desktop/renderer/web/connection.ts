import {decodeWire, encodeWire} from '../../shared/webWire';
import {bridgeRequests, requests, type SessionChangesMessage} from '../../shared/ipc';

export type WebPhase = 'checking' | 'unpaired' | 'requesting' | 'pending' | 'connected' | 'reconnecting' | 'offline' | 'denied' | 'revoked' | 'busy' | 'full';

export interface WebConnection {
  readonly phase: WebPhase;
  readonly code?: string;
  readonly workspace: boolean;
}

export function createStore<T>(value: T) {
  const listeners = new Set<() => void>();
  return {
    get: () => value,
    set(next: T) {
      value = next;
      for (const listener of listeners) listener();
    },
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
  };
}

export const connection = createStore<WebConnection>({phase: 'checking', workspace: false});
export const sessionChanges = new Set<(message: SessionChangesMessage) => void>();

const json = {'Content-Type': 'application/json'};
let source: EventSource | undefined;
const REQUEST_TIMEOUT_MS = 10_000;
const RPC_TIMEOUT_MS = 60_000;
let generation = 0;
let checking: Promise<void> | undefined;

function update(next: Partial<WebConnection>) {
  connection.set({...connection.get(), ...next});
}

function close() {
  source?.close();
  source = undefined;
  return ++generation;
}

function failed(status: number): Error {
  return new Error(`Oh My GUI answered with HTTP ${status}.`);
}

let offset = 0;
let latest = 0;

function ordered(message: SessionChangesMessage, base: number) {
  const revision = base + message.revision;
  latest = Math.max(latest, revision);
  return {...message, revision};
}

export async function rpc(channel: string, args: readonly unknown[]): Promise<unknown> {
  const base = offset;
  const timeout = channel === requests.awaitDelivery.channel ? 24 * 60 * 60_000 : RPC_TIMEOUT_MS;
  const response = await fetch('/rpc', {method: 'POST', headers: json, body: encodeWire([channel, args]), signal: AbortSignal.timeout(timeout)});
  if ((response.status === 401 || response.status === 403) && connection.get().workspace) void revalidate();
  let result: unknown;
  try {
    result = decodeWire(await response.text());
  } catch {
    throw failed(response.status);
  }
  if (result === null || typeof result !== 'object') throw failed(response.status);
  if ('error' in result) throw new Error(String(result.error));
  if (!response.ok) throw failed(response.status);
  if (!('value' in result)) return undefined;
  return channel === bridgeRequests.sessionChangesSnapshot.channel ? ordered(result.value as SessionChangesMessage, base) : result.value;
}

export function revalidate(): Promise<void> {
  return checking ??= (async () => {
    const run = close();
    let state: unknown;
    try {
      const response = await fetch('/status', {cache: 'no-store', signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS)});
      const body: unknown = response.ok ? await response.json() : null;
      if (body !== null && typeof body === 'object' && 'state' in body) state = body.state;
    } catch {
      state = undefined;
    }
    checking = undefined;
    if (run !== generation) return;
    if (state === 'approved') listen();
    else if (state === 'pending') void pair();
    else if (state === 'unknown') update({phase: connection.get().workspace ? 'revoked' : 'unpaired', code: undefined, workspace: false});
    else update({phase: 'offline'});
  })();
}

export async function pair(): Promise<void> {
  const run = close();
  update({phase: 'requesting', code: undefined});
  try {
    const response = await fetch('/pair', {method: 'POST', headers: json, body: '{}', signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS)});
    if (response.status === 429 || response.status === 409) {
      if (run === generation) update({phase: response.status === 429 ? 'busy' : 'full'});
      return;
    }
    const result: unknown = await response.json();
    if (run !== generation) return;
    if (result === null || typeof result !== 'object' || !('approved' in result)) throw failed(response.status);
    if (result.approved !== true) update({phase: 'pending', code: 'code' in result ? String(result.code) : undefined});
    listen();
  } catch {
    if (run === generation) update({phase: 'offline'});
  }
}

function listen() {
  close();
  const events = source = new EventSource('/events');
  const current = () => source === events;
  const changed = () => window.dispatchEvent(new Event('omgui-workspace-changed'));
  events.addEventListener('approved', () => {
    if (!current()) return;
    const resync = connection.get().workspace;
    update({phase: 'connected', code: undefined, workspace: true});
    changed();
    if (!resync) return;
    offset = latest + 2;
    void rpc(bridgeRequests.sessionChangesSnapshot.channel, []).then(message => {
      if (current()) for (const listener of sessionChanges) listener(message as SessionChangesMessage);
    }, () => {});
  });
  events.addEventListener('workspace', () => {
    if (current()) changed();
  });
  for (const phase of ['denied', 'revoked'] as const) {
    events.addEventListener(phase, () => {
      if (!current()) return;
      close();
      update({phase, code: undefined, workspace: false});
    });
  }
  events.addEventListener('changes', event => {
    if (!current()) return;
    const message = ordered(JSON.parse((event as MessageEvent<string>).data), offset);
    for (const listener of sessionChanges) listener(message);
  });
  events.onerror = () => {
    if (!current()) return;
    if (events.readyState === EventSource.CLOSED) void revalidate();
    else if (connection.get().phase === 'connected') update({phase: 'reconnecting'});
  };
}
