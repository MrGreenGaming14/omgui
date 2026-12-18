import assert from 'node:assert/strict';
import {once} from 'node:events';
import {mkdtemp, rm, writeFile} from 'node:fs/promises';
import {request, type IncomingMessage} from 'node:http';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {requests} from '../../../app/composition/ipc';
import {decodeWire, encodeWire} from '../shared/webWire';
import {WebServer} from './webServer';

const origin = 'https://studio.example.ts.net:8443';

test('approval gates workspace data, survives reopening and is revoked for live and returning clients', {timeout: 8000}, async t => {
  const dir = await mkdtemp(join(tmpdir(), 'omgui-web-'));
  let port = 0, token = '', code = '';
  let decide!: (allow: boolean) => void;
  let calls = 0;
  const app = new WebServer({
    async webStart(_, address, secret) { port = address; token = secret; return origin; },
    async webStop() { port = 0; },
  }, dir, dir, {
    confirm(_, digits) { code = digits; return new Promise(resolve => { decide = resolve; }); },
    changed() {}, release() {},
    async invoke(_, channel) {
      assert.equal(channel, 'omgui:listProjects');
      calls++;
      return ['Orchard'];
    },
  });
  t.after(async () => {
    await app.setEnabled(false);
    await rm(dir, {recursive: true, force: true});
  });
  await writeFile(join(dir, 'index.html'), 'workspace');
  await app.setEnabled(true);
  let cookie = '';
  async function send(path: string, overrides: Record<string, string> = {}) {
    const post = path === '/pair' || path === '/rpc';
    const req = request({host: '127.0.0.1', port, path, method: post ? 'POST' : 'GET', signal: t.signal, headers: {
      host: new URL(origin).host, origin, cookie, 'x-omgui-proxy': token, 'content-type': 'application/json', ...overrides,
    }});
    req.end(post ? JSON.stringify(path === '/pair' ? {} : ['omgui:listProjects', []]) : undefined);
    const [res] = await once(req, 'response');
    if (path === '/events') return res;
    let text = '';
    for await (const data of res) text += data;
    return {status: res.statusCode, text, cookie: res.headers['set-cookie']?.[0]};
  }
  assert.equal((await send('/', {'x-omgui-proxy': ''})).status, 403);
  assert.equal((await send('/')).text, 'workspace');
  assert.equal((await send('/pair', {origin: 'https://elsewhere.example'})).status, 403);
  assert.equal((await send('/rpc')).status, 403);
  const pair = await send('/pair');
  assert.equal((await send('/pair')).status, 429);
  cookie = pair.cookie.split(';')[0];
  assert.match(pair.cookie, /Secure; HttpOnly; SameSite=Strict/);
  assert.equal(JSON.parse(pair.text).code, code);
  assert.equal(JSON.parse((await send('/pair')).text).code, code);
  assert.equal((await send('/rpc')).status, 403);
  const stream = (await send('/events'))[Symbol.asyncIterator]();
  assert.match(String((await stream.next()).value), /event: pending/);
  decide(true);
  assert.match(String((await stream.next()).value), /event: approved/);
  assert.equal(calls, 0);
  assert.deepEqual(JSON.parse((await send('/rpc')).text).value, ['Orchard']);
  app.publish({revision: 2, changes: null});
  assert.match(String((await stream.next()).value), /event: changes\ndata: .*"revision":2/);
  await app.setEnabled(false);
  assert.equal((await stream.next()).done, true);
  await app.setEnabled(true);
  assert.equal(JSON.parse((await send('/status')).text).state, 'approved');
  const live = (await send('/events'))[Symbol.asyncIterator]();
  assert.match(String((await live.next()).value), /event: approved/);
  await app.revoke(app.state().devices[0].id);
  assert.match(String((await live.next()).value), /event: revoked/);
  assert.equal((await send('/rpc')).status, 403);
  await app.setEnabled(false);
  await app.setEnabled(true);
  assert.equal((await send('/rpc')).status, 403);
  assert.equal(calls, 1);
  cookie = (await send('/pair')).cookie.split(';')[0];
  decide(false);
  assert.equal(JSON.parse((await send('/status')).text).state, 'unknown');
});

function frames(res: IncomingMessage) {
  const chunks = res.setEncoding('utf8')[Symbol.asyncIterator]();
  let buffer = '';
  return async () => {
    while (!buffer.includes('\n\n')) {
      const next = await chunks.next();
      if (next.done) return null;
      buffer += next.value;
    }
    const end = buffer.indexOf('\n\n');
    const frame = buffer.slice(0, end);
    buffer = buffer.slice(end + 2);
    return frame;
  };
}

test('event streams beat for pending and approved browsers, survive full capacity and stop with streams and restarts', {timeout: 8000}, async t => {
  t.mock.timers.enable({apis: ['setInterval']});
  const dir = await mkdtemp(join(tmpdir(), 'omgui-web-'));
  let port = 0, token = '';
  let decide!: (allow: boolean) => void;
  let released = () => {};
  let releases = 0;
  const app = new WebServer({
    async webStart(_, address, secret) { port = address; token = secret; return origin; },
    async webStop() {},
  }, dir, dir, {
    confirm() { return new Promise(resolve => { decide = resolve; }); },
    changed() {}, async invoke() {},
    release() { releases++; released(); },
  });
  t.after(async () => {
    await app.setEnabled(false);
    await rm(dir, {recursive: true, force: true});
  });
  await app.setEnabled(true);
  async function open(path: string, cookie = '') {
    const req = request({host: '127.0.0.1', port, path, method: path === '/pair' ? 'POST' : 'GET', signal: t.signal, headers: {
      host: new URL(origin).host, origin, cookie, 'x-omgui-proxy': token, 'content-type': 'application/json',
    }});
    req.end(path === '/pair' ? '{}' : undefined);
    const [res] = await once(req, 'response');
    return res as IncomingMessage;
  }
  async function pair() {
    const res = await open('/pair');
    res.resume();
    return res.headers['set-cookie']![0].split(';')[0];
  }
  const beat = 'event: heartbeat\ndata: {}';

  const stranger = await open('/events');
  const strangerNext = frames(stranger);
  assert.equal(await strangerNext(), 'event: revoked\ndata: {}');
  assert.equal(await strangerNext(), null);

  const cookie = await pair();
  const first = await open('/events', cookie);
  assert.equal(first.headers['content-type'], 'text/event-stream');
  const firstNext = frames(first);
  assert.equal(await firstNext(), 'event: pending\ndata: {}');
  t.mock.timers.tick(10_000);
  assert.equal(await firstNext(), beat);
  decide(true);
  assert.equal(await firstNext(), 'event: approved\ndata: {}');
  t.mock.timers.tick(10_000);
  assert.equal(await firstNext(), beat);

  const crowd = [{res: first, next: firstNext}];
  for (let index = 1; index < 12; index++) {
    const res = await open('/events', cookie);
    const next = frames(res);
    assert.equal(await next(), 'event: approved\ndata: {}');
    crowd.push({res, next});
  }
  const overflow = await open('/events', cookie);
  overflow.resume();
  assert.equal(overflow.statusCode, 503);
  assert.notEqual(overflow.headers['content-type'], 'text/event-stream');
  const status = await open('/status', cookie);
  let text = '';
  for await (const data of status) text += data;
  assert.equal(JSON.parse(text).state, 'approved');
  t.mock.timers.tick(10_000);
  for (const {next} of crowd) assert.equal(await next(), beat);

  const closed = crowd.pop()!;
  closed.res.destroy();
  await once(closed.res, 'close');
  let reconnect: IncomingMessage;
  do {
    reconnect = await open('/events', cookie);
    if (reconnect.statusCode !== 200) reconnect.resume();
  } while (reconnect.statusCode !== 200);
  const reconnectNext = frames(reconnect);
  assert.equal(await reconnectNext(), 'event: approved\ndata: {}');
  crowd.push({res: reconnect, next: reconnectNext});
  t.mock.timers.tick(10_000);
  for (const {next} of crowd) assert.equal(await next(), beat);
  assert.equal(releases, 0);

  let gone = new Promise<void>(resolve => { released = resolve; });
  for (const {res} of crowd) res.destroy();
  await gone;
  assert.equal(releases, 1);

  const again = frames(await open('/events', cookie));
  assert.equal(await again(), 'event: approved\ndata: {}');
  t.mock.timers.tick(10_000);
  assert.equal(await again(), beat);
  gone = new Promise<void>(resolve => { released = resolve; });
  await app.setEnabled(false);
  await gone;
  assert.equal(await again(), null);

  await app.setEnabled(true);
  const restarted = frames(await open('/events', cookie));
  assert.equal(await restarted(), 'event: approved\ndata: {}');
  t.mock.timers.tick(10_000);
  assert.equal(await restarted(), beat);

  const late = await pair();
  const waiting = frames(await open('/events', late));
  assert.equal(await waiting(), 'event: pending\ndata: {}');
  await app.setEnabled(false);
  assert.equal(await waiting(), 'event: denied\ndata: {}');
  assert.equal(await waiting(), null);
  assert.equal(await restarted(), null);
  decide(true);
  await app.setEnabled(true);
  const stale = await open('/status', late);
  text = '';
  for await (const data of stale) text += data;
  assert.equal(JSON.parse(text).state, 'unknown');
});

test('browser prompt uploads preserve optional fields, marker-like text and byte offsets', () => {
  const bytes = Buffer.from([99, 1, 255, 0, 98]).subarray(1, 4);
  const wire = encodeWire(['s1', '~u', undefined, 'queue', [{name: '~bbook.txt', bytes}]]);
  const [id, text, images, mode, files] = requests.send.parse(decodeWire(wire) as unknown[]);
  assert.deepEqual([id, text, images, mode], ['s1', '~u', undefined, 'queue']);
  assert.equal(files?.[0].name, '~bbook.txt');
  assert.deepEqual(Array.from(files![0].bytes), [1, 255, 0]);
});
