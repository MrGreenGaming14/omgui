import assert from 'node:assert/strict';
import {once} from 'node:events';
import {mkdtemp, rm, writeFile} from 'node:fs/promises';
import {request} from 'node:http';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {parseSend} from '../shared/ipc';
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

test('browser prompt uploads preserve optional fields, marker-like text and byte offsets', () => {
  const bytes = Buffer.from([99, 1, 255, 0, 98]).subarray(1, 4);
  const wire = encodeWire(['s1', '~u', undefined, 'queue', [{name: '~bbook.txt', bytes}]]);
  const [id, text, images, mode, files] = parseSend(decodeWire(wire) as unknown[]);
  assert.deepEqual([id, text, images, mode], ['s1', '~u', undefined, 'queue']);
  assert.equal(files?.[0].name, '~bbook.txt');
  assert.deepEqual(Array.from(files![0].bytes), [1, 255, 0]);
});
