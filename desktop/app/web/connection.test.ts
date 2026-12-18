import assert from 'node:assert/strict';
import {once} from 'node:events';
import {test} from 'node:test';
import {setImmediate} from 'node:timers/promises';
import {webProtocol} from '../composition/web';
import {createContext, createElement, useContext} from 'react';
import {renderToStaticMarkup} from 'react-dom/server';
import {WebWorkspace} from './WebApp';
import {browserEnvironment, createWebConnection, HEARTBEAT_GRACE_MS, RETRY_BASE_MS, WAKE_PROBE_MS, type WebEvents} from './connection';

class FakeEvents implements WebEvents {
  readyState = 0;
  readonly listeners = new Map<string, Set<(event: MessageEvent<string>) => void>>();
  addEventListener(type: string, listener: (event: MessageEvent<string>) => void) {
    if (!this.listeners.has(type)) this.listeners.set(type, new Set());
    this.listeners.get(type)!.add(listener);
  }
  close() {
    this.readyState = 2;
  }
  emit(type: string, data = '{}') {
    if (type !== 'error') this.readyState = 1;
    for (const listener of this.listeners.get(type) ?? []) listener({data} as MessageEvent<string>);
  }
}

type Status = 'approved' | 'pending' | 'unknown' | 'fail';
type Rpc = (channel: string, signal: AbortSignal) => unknown;

function setup({statuses = [] as Status[], rpc = (() => null) as Rpc} = {}) {
  let time = 1_000_000;
  let timerId = 0;
  const timers = new Map<number, {at: number; run: () => void}>();
  const streams: FakeEvents[] = [];
  const calls: string[] = [];
  const state = {visibilityState: 'visible' as DocumentVisibilityState, online: true, workspaceChanges: 0};
  const web = createWebConnection({
    async fetch(url, init) {
      if (url === '/rpc') {
        const [channel] = JSON.parse(String(init.body)) as [string];
        calls.push(`rpc ${channel}`);
        const value = await rpc(channel, init.signal!);
        if (value instanceof Error) throw value;
        return new Response(webProtocol.encodeWire({value}));
      }
      calls.push(url);
      if (url === '/pair') return Response.json({approved: false, code: '123456'});
      const status = statuses.shift() ?? 'fail';
      if (status === 'fail') throw new TypeError('Failed to fetch');
      return Response.json({state: status});
    },
    events() {
      const events = new FakeEvents();
      streams.push(events);
      calls.push('/events');
      return events;
    },
    now: () => time,
    setTimer(run, ms) {
      const id = ++timerId;
      timers.set(id, {at: time + ms, run});
      return () => { timers.delete(id); };
    },
    visible: browserEnvironment(state).visible,
    online: () => state.online,
    workspaceChanged: () => { state.workspaceChanges++; },
  }, webProtocol);
  const settle = () => setImmediate();
  return {
    web,
    state,
    streams,
    calls,
    settle,
    stream: () => streams.at(-1)!,
    phase: () => web.connection.get().phase,
    async advance(ms: number) {
      const end = time + ms;
      for (;;) {
        const due = [...timers].filter(([, timer]) => timer.at <= end).sort(([, a], [, b]) => a.at - b.at)[0];
        if (!due) break;
        timers.delete(due[0]);
        time = due[1].at;
        due[1].run();
        await settle();
      }
      time = end;
      await settle();
    },
    sleep(ms: number) {
      time += ms;
    },
    pendingTimers: () => timers.size,
  };
}

async function connected(statuses: Status[] = [], rpc?: Rpc) {
  const page = setup({statuses: ['approved', ...statuses], rpc});
  await page.web.revalidate();
  page.stream().emit('approved');
  assert.equal(page.phase(), 'connected');
  page.calls.length = 0;
  return page;
}

test('harness edits notify connected browsers until they unsubscribe', async () => {
  const page = await connected();
  let changes = 0;
  const stop = page.web.onHarnessesChanged(() => { changes++; });
  page.stream().emit('workspace');
  assert.equal(changes, 0);
  page.stream().emit('harnesses');
  assert.equal(changes, 1);
  stop();
  page.stream().emit('harnesses');
  assert.equal(changes, 1);
});

test('workspace stays mounted but reports disconnection until approval resumes', async () => {
  const page = await connected(['approved']);
  const WebConnected = createContext(false);
  function Status() {
    return useContext(WebConnected) ? 'Connected' : 'Reconnecting';
  }
  const status = () => renderToStaticMarkup(createElement(WebWorkspace, {
    state: page.web.connection.get(), WebConnected, children: createElement(Status),
  }));
  assert.equal(status(), 'Connected');
  page.stream().emit('error');
  await page.settle();
  assert.equal(status(), 'Reconnecting');
  page.stream().emit('approved');
  assert.equal(status(), 'Connected');
  page.stream().emit('revoked');
  assert.equal(status(), '');
});

test('delivery waits have a day to complete while ordinary requests expire after a minute', async t => {
  t.mock.timers.enable({apis: ['setTimeout']});
  t.mock.method(AbortSignal, 'timeout', (ms: number) => {
    const controller = new AbortController();
    setTimeout(() => controller.abort(), ms);
    return controller.signal;
  });
  const page = await connected([], async (_, signal) => {
    await once(signal, 'abort');
    signal.throwIfAborted();
  });
  const delivery = page.web.rpc(webProtocol.awaitDelivery, []);
  const prompt = page.web.rpc('sendPrompt', ['session', 'hello']);
  const expired: string[] = [];
  void delivery.catch(() => expired.push('delivery'));
  void prompt.catch(() => expired.push('prompt'));
  t.mock.timers.tick(60_000);
  await page.settle();
  assert.deepEqual(expired, ['prompt']);
  t.mock.timers.tick(86_400_000 - 60_000);
  await page.settle();
  assert.deepEqual(expired, ['prompt', 'delivery']);
});

test('a silent "connected" stream is replaced and the mounted workspace resyncs from a snapshot', async () => {
  const snapshot = {revision: 1, sessions: []};
  const page = await connected(['approved'], channel => channel === webProtocol.snapshot ? snapshot : null);
  const received: unknown[] = [];
  page.web.sessionChanges.add(message => received.push(message));
  const first = page.stream();
  await page.advance(10_000);
  first.emit('heartbeat');
  await page.advance(HEARTBEAT_GRACE_MS - 1);
  assert.equal(first.readyState, 1, 'heartbeats keep the stream alive');
  assert.deepEqual(page.calls, []);
  await page.advance(1);
  assert.equal(first.readyState, 2);
  assert.equal(page.phase(), 'reconnecting');
  assert.equal(page.web.connection.get().workspace, true, 'drafts stay mounted while reconnecting');
  assert.deepEqual(page.calls, ['/status', '/events']);
  page.stream().emit('approved');
  await page.settle();
  assert.equal(page.phase(), 'connected');
  assert.deepEqual(page.calls, ['/status', '/events', `rpc ${webProtocol.snapshot}`]);
  assert.equal(received.length, 1);
  first.emit('revoked');
  assert.equal(page.phase(), 'connected', 'events from a replaced stream are ignored');
});

test('a stream that never delivers its first event is replaced after a backoff', async () => {
  const page = setup({statuses: ['approved', 'approved']});
  await page.web.revalidate();
  await page.advance(HEARTBEAT_GRACE_MS);
  assert.equal(page.streams[0].readyState, 2);
  assert.equal(page.phase(), 'checking');
  await page.advance(RETRY_BASE_MS);
  assert.equal(page.streams.length, 2);
});

test('a stream that keeps failing before its first event backs off instead of looping', async () => {
  const page = setup({statuses: ['approved', 'approved', 'approved', 'approved']});
  await page.web.revalidate();
  page.stream().emit('error');
  await page.settle();
  assert.deepEqual(page.calls, ['/status', '/events']);
  await page.advance(RETRY_BASE_MS);
  page.stream().emit('error');
  await page.advance(2 * RETRY_BASE_MS - 1);
  assert.equal(page.streams.length, 2);
  await page.advance(1);
  assert.equal(page.streams.length, 3);
  page.stream().emit('approved');
  page.stream().emit('error');
  await page.settle();
  assert.equal(page.streams.length, 4, 'an answered stream reconnects at once');
});

test('waking after a long sleep reconnects at once, before any timer runs', async () => {
  const page = await connected(['approved']);
  page.state.visibilityState = 'hidden';
  page.sleep(5 * 60_000);
  page.state.visibilityState = 'visible';
  page.web.wake();
  await page.settle();
  assert.equal(page.streams[0].readyState, 2);
  assert.deepEqual(page.calls, ['/status', '/events']);
  page.stream().emit('approved');
  assert.equal(page.phase(), 'connected');
  assert.equal(page.web.connection.get().workspace, true);
});

test('repeated wake and network signals keep a healthy stream open', async () => {
  const page = await connected();
  const stream = page.stream();
  await page.advance(5_000);
  stream.emit('heartbeat');
  for (let i = 0; i < 3; i++) {
    page.web.wake();
    page.web.network();
  }
  await page.advance(WAKE_PROBE_MS - 1);
  stream.emit('heartbeat');
  await page.advance(HEARTBEAT_GRACE_MS - 1);
  assert.equal(stream.readyState, 1);
  assert.deepEqual(page.calls, []);
});

test('after a wake or network change, a stream that misses its next heartbeat is replaced early', async () => {
  const page = await connected(['approved']);
  page.web.network();
  page.web.wake();
  await page.advance(WAKE_PROBE_MS - 1);
  assert.deepEqual(page.calls, []);
  await page.advance(1);
  assert.equal(page.streams[0].readyState, 2);
  assert.deepEqual(page.calls, ['/status', '/events']);
});

test('a dropped stream retries with bounded backoff while visible and recovers', async () => {
  const page = await connected(['fail', 'fail', 'fail', 'fail', 'approved']);
  page.stream().emit('error');
  await page.settle();
  assert.equal(page.phase(), 'reconnecting');
  await page.advance(RETRY_BASE_MS);
  assert.equal(page.phase(), 'reconnecting', 'short outages stay quiet');
  await page.advance(2 * RETRY_BASE_MS);
  assert.equal(page.phase(), 'offline');
  assert.equal(page.web.connection.get().workspace, true);
  await page.advance(4 * RETRY_BASE_MS - 1);
  assert.equal(page.calls.filter(call => call === '/status').length, 3);
  await page.advance(1);
  assert.equal(page.calls.filter(call => call === '/status').length, 4);
  await page.advance(8 * RETRY_BASE_MS);
  page.stream().emit('approved');
  assert.equal(page.phase(), 'connected');
  assert.equal(page.pendingTimers(), 1, 'only the heartbeat watchdog remains');
});

test('wake deduplicates completed failures for one second without delaying a later reconnect', async () => {
  const page = setup({statuses: ['fail', 'fail', 'approved']});
  await page.web.revalidate();
  await page.advance(999);
  assert.deepEqual(page.calls, ['/status']);
  await page.advance(1);
  assert.deepEqual(page.calls, ['/status', '/status']);
  await page.advance(999);
  page.web.wake();
  await page.settle();
  assert.deepEqual(page.calls, ['/status', '/status']);
  await page.advance(1);
  page.web.wake();
  await page.settle();
  assert.deepEqual(page.calls, ['/status', '/status', '/status', '/events']);
});

test('the backoff waits while hidden and resumes immediately on wake, once for duplicate signals', async () => {
  const page = setup({statuses: ['fail', 'fail', 'approved']});
  await page.web.revalidate();
  page.state.visibilityState = 'hidden';
  await page.advance(RETRY_BASE_MS);
  assert.deepEqual(page.calls, ['/status', '/status']);
  await page.advance(10 * RETRY_BASE_MS);
  assert.equal(page.pendingTimers(), 0);
  page.state.visibilityState = 'visible';
  page.web.wake();
  page.web.wake();
  page.web.network();
  await page.settle();
  page.web.wake();
  await page.settle();
  assert.deepEqual(page.calls, ['/status', '/status', '/status', '/events']);
});

test('losing the network is caught by the stream probe; coming back online retries without waiting for the backoff', async () => {
  const page = await connected(['fail', 'approved']);
  page.state.online = false;
  page.web.network();
  await page.advance(WAKE_PROBE_MS);
  assert.equal(page.phase(), 'offline');
  page.state.online = true;
  page.web.network();
  await page.settle();
  assert.deepEqual(page.calls, ['/status', '/status', '/events']);
});

test('manual Try again checks immediately and restarts the backoff', async () => {
  const page = setup({statuses: ['fail', 'fail', 'fail', 'fail', 'approved']});
  await page.web.revalidate();
  await page.advance(3 * RETRY_BASE_MS);
  assert.equal(page.phase(), 'offline');
  await page.web.retry();
  assert.equal(page.calls.filter(call => call === '/status').length, 4);
  await page.advance(RETRY_BASE_MS);
  assert.equal(page.calls.at(-1), '/events');
});

test('revocation is terminal: no automatic status checks or access requests', async () => {
  const page = await connected();
  page.stream().emit('revoked');
  assert.deepEqual(page.web.connection.get(), {phase: 'revoked', code: undefined, workspace: false});
  assert.equal(page.stream().readyState, 2);
  page.sleep(60_000);
  page.web.wake();
  page.web.network();
  await page.advance(10 * 60_000);
  assert.deepEqual(page.calls, []);
  await page.web.pair();
  assert.deepEqual(page.calls, ['/pair', '/events']);
  assert.equal(page.phase(), 'pending');
});

test('access lost while away shows revoked without asking for access again', async () => {
  const page = await connected(['unknown']);
  page.stream().emit('error');
  await page.settle();
  assert.deepEqual(page.web.connection.get(), {phase: 'revoked', code: undefined, workspace: false});
  await page.advance(10 * 60_000);
  page.web.wake();
  assert.deepEqual(page.calls, ['/status']);
});

test('an unpaired browser waits for the user to request access', async () => {
  const page = setup({statuses: ['unknown']});
  await page.web.revalidate();
  assert.equal(page.phase(), 'unpaired');
  page.web.wake();
  page.web.network();
  await page.advance(60_000);
  assert.deepEqual(page.calls, ['/status']);
});

test('a pending request resumes its stream without a new pairing request', async () => {
  const page = setup({statuses: ['pending', 'pending']});
  await page.web.revalidate();
  await page.settle();
  assert.deepEqual(page.web.connection.get(), {phase: 'pending', code: '123456', workspace: false});
  assert.deepEqual(page.calls, ['/status', '/pair', '/events']);
  page.stream().emit('pending');
  await page.advance(HEARTBEAT_GRACE_MS);
  assert.deepEqual(page.calls, ['/status', '/pair', '/events', '/status', '/events']);
  assert.deepEqual(page.web.connection.get(), {phase: 'pending', code: '123456', workspace: false});
  page.stream().emit('approved');
  assert.deepEqual(page.web.connection.get(), {phase: 'connected', code: undefined, workspace: true});
});

test('a lost RPC response is not resent; it only checks the stream', async () => {
  const page = await connected(['approved'], () => new TypeError('Failed to fetch'));
  await assert.rejects(page.web.rpc('sendPrompt', ['session', 'hello']), TypeError);
  assert.deepEqual(page.calls, ['rpc sendPrompt']);
  assert.equal(page.streams[0].readyState, 1, 'a fresh stream stays open');
  await page.advance(WAKE_PROBE_MS);
  assert.deepEqual(page.calls, ['rpc sendPrompt', '/status', '/events']);
});
