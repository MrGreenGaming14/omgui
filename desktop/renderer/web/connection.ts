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

/** The subset of EventSource the connection uses. */
export interface WebEvents {
  readonly readyState: number;
  addEventListener(type: string, listener: (event: MessageEvent<string>) => void): void;
  close(): void;
}

export interface WebEnv {
  fetch(url: string, init: RequestInit): Promise<Response>;
  events(url: string): WebEvents;
  /** Wall-clock milliseconds; keeps advancing while a phone sleeps, unlike suspended timers. */
  now(): number;
  /** Runs `run` after `ms`; returns a cancel function. */
  setTimer(run: () => void, ms: number): () => void;
  visible(): boolean;
  online(): boolean;
  workspaceChanged(): void;
}

// The host sends `heartbeat` on every /events stream every 10 seconds.
export const HEARTBEAT_GRACE_MS = 30_000;
/** After a wake or network change, a live stream must deliver an event within this window. */
export const WAKE_PROBE_MS = 12_000;
export const RETRY_BASE_MS = 1_000;
export const RETRY_MAX_MS = 30_000;
/** Failed status checks shown as checking/reconnecting before the page reports offline. */
export const QUIET_FAILURES = 3;
/** focus, pageshow and visibilitychange arrive together; one status check covers them. */
export const WAKE_DEDUPE_MS = 1_000;
const REQUEST_TIMEOUT_MS = 10_000;
const RPC_TIMEOUT_MS = 60_000;
const CLOSED = 2;
const json = {'Content-Type': 'application/json'};

function failed(status: number): Error {
  return new Error(`Oh My GUI answered with HTTP ${status}.`);
}

export function createWebConnection(env: WebEnv) {
  const connection = createStore<WebConnection>({phase: 'checking', workspace: false});
  const sessionChanges = new Set<(message: SessionChangesMessage) => void>();
  let source: WebEvents | undefined;
  let generation = 0;
  let checking: Promise<void> | undefined;
  /** Whether the current stream has delivered an event. */
  let opened = false;
  let lastEvent = 0;
  let deadline = 0;
  let cancelWatchdog: (() => void) | undefined;
  let cancelRetry: (() => void) | undefined;
  let failures = 0;
  let lastAttempt = -Infinity;
  let offset = 0;
  let latest = 0;

  function update(next: Partial<WebConnection>) {
    connection.set({...connection.get(), ...next});
  }

  function ordered(message: SessionChangesMessage, base: number) {
    const revision = base + message.revision;
    latest = Math.max(latest, revision);
    return {...message, revision};
  }

  /** Drops the stream and every pending timer; returns the new generation. */
  function stop() {
    source?.close();
    source = undefined;
    cancelWatchdog?.();
    cancelWatchdog = undefined;
    cancelRetry?.();
    cancelRetry = undefined;
    return ++generation;
  }

  function watch(at: number) {
    cancelWatchdog?.();
    deadline = at;
    const run = generation;
    cancelWatchdog = env.setTimer(() => {
      cancelWatchdog = undefined;
      if (run === generation) lost();
    }, Math.max(0, at - env.now()));
  }

  function retryLater() {
    if (!env.visible()) return;
    const run = generation;
    const delay = Math.min(RETRY_BASE_MS * 2 ** Math.max(0, failures - 1), RETRY_MAX_MS);
    cancelRetry?.();
    cancelRetry = env.setTimer(() => {
      cancelRetry = undefined;
      if (run === generation) void revalidate();
    }, delay);
  }

  function failedAttempt() {
    failures++;
    const {phase} = connection.get();
    if (!env.online() || failures >= QUIET_FAILURES || (phase !== 'checking' && phase !== 'reconnecting')) update({phase: 'offline'});
    retryLater();
  }

  /** The current stream died or went silent: replace it, keeping the mounted workspace. */
  function lost() {
    stop();
    if (connection.get().phase === 'connected') update({phase: 'reconnecting'});
    // A replacement that never answered counts as a failed attempt, so it backs off.
    if (opened) void revalidate();
    else failedAttempt();
  }

  /**
   * Checks a stream that may have died while the page slept or the network changed.
   * A healthy stream stays open; it only has to prove itself with its next heartbeat.
   */
  function probe(now: number) {
    if (!source) return;
    if (source.readyState === CLOSED || now - lastEvent >= HEARTBEAT_GRACE_MS) lost();
    else if (now + WAKE_PROBE_MS < deadline) watch(now + WAKE_PROBE_MS);
  }

  function recover(now: number) {
    if (source) return probe(now);
    const {phase} = connection.get();
    if (checking || (phase !== 'checking' && phase !== 'reconnecting' && phase !== 'offline')) return;
    failures = 0;
    void revalidate();
  }

  async function rpc(channel: string, args: readonly unknown[]): Promise<unknown> {
    const base = offset;
    const timeout = channel === requests.awaitDelivery.channel ? 24 * 60 * 60_000 : RPC_TIMEOUT_MS;
    let response: Response;
    try {
      response = await env.fetch('/rpc', {method: 'POST', headers: json, body: encodeWire([channel, args]), signal: AbortSignal.timeout(timeout)});
    } catch (error) {
      // The request may have run on the host; never resend it. Only check the stream.
      probe(env.now());
      throw error;
    }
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

  function revalidate(): Promise<void> {
    return checking ??= (async () => {
      const run = stop();
      lastAttempt = env.now();
      let state: unknown;
      try {
        const response = await env.fetch('/status', {cache: 'no-store', signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS)});
        const body: unknown = response.ok ? await response.json() : null;
        if (body !== null && typeof body === 'object' && 'state' in body) state = body.state;
      } catch {
        state = undefined;
      }
      checking = undefined;
      if (run !== generation) return;
      // Failures reset only once the new stream answers, so a stream that keeps failing backs off.
      if (state === 'approved') listen();
      else if (state === 'pending') {
        // Resume the request this browser already holds; only ask for its code when it is unknown.
        if (connection.get().code === undefined) void pair();
        else {
          update({phase: 'pending'});
          listen();
        }
      } else if (state === 'unknown') {
        failures = 0;
        update({phase: connection.get().workspace ? 'revoked' : 'unpaired', code: undefined, workspace: false});
      } else failedAttempt();
    })();
  }

  async function pair(): Promise<void> {
    const run = stop();
    failures = 0;
    update({phase: 'requesting', code: undefined});
    try {
      const response = await env.fetch('/pair', {method: 'POST', headers: json, body: '{}', signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS)});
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
    const run = stop();
    const events = source = env.events('/events');
    const current = () => run === generation;
    const on = (type: string, handle?: (event: MessageEvent<string>) => void) => {
      events.addEventListener(type, event => {
        if (!current()) return;
        opened = true;
        failures = 0;
        lastEvent = env.now();
        watch(lastEvent + HEARTBEAT_GRACE_MS);
        handle?.(event);
      });
    };
    opened = false;
    lastEvent = env.now();
    watch(lastEvent + HEARTBEAT_GRACE_MS);
    on('heartbeat');
    on('pending');
    on('approved', () => {
      const resync = connection.get().workspace;
      update({phase: 'connected', code: undefined, workspace: true});
      env.workspaceChanged();
      if (!resync) return;
      offset = latest + 2;
      void rpc(bridgeRequests.sessionChangesSnapshot.channel, []).then(message => {
        if (current()) for (const listener of sessionChanges) listener(message as SessionChangesMessage);
      }, () => {});
    });
    on('workspace', () => env.workspaceChanged());
    for (const phase of ['denied', 'revoked'] as const) {
      on(phase, () => {
        stop();
        failures = 0;
        update({phase, code: undefined, workspace: false});
      });
    }
    on('changes', event => {
      const message = ordered(JSON.parse(event.data), offset);
      for (const listener of sessionChanges) listener(message);
    });
    // EventSource would retry on its own without re-checking access; take over instead.
    events.addEventListener('error', () => {
      if (current()) lost();
    });
  }

  return {
    connection,
    sessionChanges,
    rpc,
    revalidate,
    pair,
    /** Manual Try again: check now and restart the backoff. */
    retry() {
      failures = 0;
      return revalidate();
    },
    /** The page became visible, was restored or focused. */
    wake() {
      const now = env.now();
      if (env.visible() && (source || now - lastAttempt >= WAKE_DEDUPE_MS)) recover(now);
    },
    /** The device went online/offline or changed network. */
    network() {
      if (source || env.online()) recover(env.now());
    },
  };
}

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
});

export const {connection, sessionChanges, rpc, revalidate, pair, retry} = web;

/** Connects the web app and keeps it connected across sleep, wake and network changes. */
export function startWebConnection(): () => void {
  const wake = () => web.wake();
  const network = () => web.network();
  const info = (navigator as Navigator & {connection?: EventTarget}).connection;
  addEventListener('focus', wake);
  addEventListener('pageshow', wake);
  document.addEventListener('visibilitychange', wake);
  addEventListener('online', network);
  addEventListener('offline', network);
  info?.addEventListener('change', network);
  void web.revalidate();
  return () => {
    removeEventListener('focus', wake);
    removeEventListener('pageshow', wake);
    document.removeEventListener('visibilitychange', wake);
    removeEventListener('online', network);
    removeEventListener('offline', network);
    info?.removeEventListener('change', network);
  };
}
