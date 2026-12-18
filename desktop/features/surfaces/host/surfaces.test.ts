import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import type {BrowserWindow} from 'electron';
import type {Request} from '../../../app/shared/request';
import {externalLink, registerSurfaces, type SurfacesNative} from './surfaces';

type Handler = (window: BrowserWindow, ...args: unknown[]) => Promise<unknown>;

const entry = JSON.stringify({
  uri: 'surface://docs/1', name: 'a.pdf', server: 'docs', mode: 'document', width: 1, height: 1,
  shared: false, version: 0, problem: null,
});

function setup(native: Partial<SurfacesNative>, chooseFile: () => Promise<string | null>, confirmInput = async () => false) {
  const handlers = new Map<string, Handler>();
  const openExternal = mock.fn(async (_url: string) => {});
  registerSurfaces(<Args extends unknown[]>(request: Request<Args>, run: (window: BrowserWindow, ...args: Args) => Promise<unknown>) => {
    handlers.set(request.channel, async (window, ...args) => run(window, ...request.parse(args)));
  }, native as SurfacesNative, '/data', {chooseFile, openExternal, confirmInput});
  const call = (channel: string, ...args: unknown[]) => handlers.get(`omgui:${channel}`)!({} as BrowserWindow, ...args);
  return {call, openExternal};
}

test('files open only from the host dialog, with its path, and a cancelled dialog opens nothing', async () => {
  const surfacesOpenFile = mock.fn(async (_dir: string, _session: string | null, _path: string) => entry);
  let chosen: string | null = null;
  const {call} = setup({surfacesOpenFile}, async () => chosen);

  assert.equal(await call('surfacesOpenFile', 'local-session'), null);
  assert.equal(surfacesOpenFile.mock.callCount(), 0);

  chosen = '/home/me/a.pdf';
  assert.equal((await call('surfacesOpenFile', 'local-session') as {uri: string}).uri, 'surface://docs/1');
  assert.deepEqual(surfacesOpenFile.mock.calls[0]!.arguments, ['/data', 'local-session', '/home/me/a.pdf']);
  await assert.rejects(call('surfacesOpenFile', 'local-session', '/etc/passwd'), /expects 1 arguments/);
});

test('document links open in the browser only for web and mail addresses the host looked up', async () => {
  let url: string | null = 'https://example.com/a b';
  const surfacesLinkUrl = mock.fn(async () => url);
  const {call, openExternal} = setup({surfacesLinkUrl}, async () => null);

  await call('surfacesOpenLink', null, 'surface://docs/1', 0, 2, 1);
  assert.deepEqual(openExternal.mock.calls.map(c => c.arguments), [['https://example.com/a%20b']]);
  for (const bad of ['file:///C:/Windows/notepad.exe', 'javascript:alert(1)', 'ms-settings:', null]) {
    url = bad;
    await assert.rejects(call('surfacesOpenLink', null, 'surface://docs/1', 0, 2, 1), /does not lead to a web page/);
  }
  assert.equal(openExternal.mock.callCount(), 1);
  assert.equal(externalLink('mailto:me@example.com'), 'mailto:me@example.com');
});

test('frames and pages reach the renderer as bytes, input as validated JSON, and the password stays optional', async () => {
  const picture = Buffer.from([1, 2, 3, 4]);
  const surfacesFrame = mock.fn(async () => ({generation: 3, width: 2, height: 1, mime: 'image/png', data: picture, problem: null}));
  const surfacesInput = mock.fn(async (_d: string, _s: string | null, _u: string, _i: string) => null);
  const surfacesConnect = mock.fn(async (_d: string, _s: string | null, _a: string, _p: string | null) => entry);
  const {call} = setup({surfacesFrame, surfacesInput, surfacesConnect}, async () => null);

  const frame = await call('surfacesFrame', null, 'surface://vm/1', null, 0) as {data: Uint8Array; generation: number};
  assert.equal(frame.generation, 3);
  assert.ok(frame.data instanceof Uint8Array && !(frame.data instanceof Buffer));
  assert.deepEqual([...frame.data], [1, 2, 3, 4]);

  await call('surfacesInput', 's1', 'surface://vm/1', {kind: 'text', text: 'hi'});
  assert.deepEqual(JSON.parse(surfacesInput.mock.calls[0]!.arguments[3]), {kind: 'text', text: 'hi'});

  await call('surfacesConnect', null, ' localhost:5900 ', '');
  assert.deepEqual(surfacesConnect.mock.calls[0]!.arguments, ['/data', null, 'localhost:5900', null]);
});

test('Docker input is not approved by renderer fields, a canceled prompt, or a failed prompt', async () => {
  const surfacesFinishInput = mock.fn(async (_dir: string, _ticket: string, _allowed: boolean) => {});
  const pending = {ticket: 'from-native', title: 'Restart demo?', detail: 'Disposable container'};
  let reply = false;
  let fail = false;
  const {call} = setup({surfacesInput: async () => pending, surfacesFinishInput}, async () => null, async () => {
    if (fail) throw new Error('Window closed');
    return reply;
  });
  const send = () => call('surfacesInput', 's1', 'surface://docker/containers', {kind: 'mouseMove', x: 10, y: 15});
  await assert.rejects(call('surfacesInput', 's1', 'surface://docker/containers', {kind: 'mouseMove', x: 10, y: 15}, true), /expects 3/);
  assert.equal(surfacesFinishInput.mock.callCount(), 0);
  await send();
  reply = true;
  await send();
  fail = true;
  await assert.rejects(send(), /Window closed/);
  assert.deepEqual(surfacesFinishInput.mock.calls.map(call => call.arguments), [
    ['/data', 'from-native', false], ['/data', 'from-native', true], ['/data', 'from-native', false],
  ]);
});

const png = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 4, 0, 0, 0, 2, 8, 6, 0, 0, 0]);

test('previews pass the checked target to the host without opening anything and return only a valid thumbnail', async () => {
  let reply: unknown = {data: png, width: 9_000, height: 700, pages: 2, uri: null};
  const surfacesPreview = mock.fn(async (_dir: string, _session: string, _kind: string, _value: string) => reply as never);
  const surfacesOpenFile = mock.fn(async () => entry);
  const {call} = setup({surfacesPreview, surfacesOpenFile}, async () => assert.fail('A preview never asks for a file'));

  const preview = await call('surfacesPreview', 'local-session', {kind: 'file', value: 'out/a.pdf'}) as {data: Uint8Array; width: number; pages: number; uri: unknown};
  assert.deepEqual(surfacesPreview.mock.calls[0]!.arguments, ['/data', 'local-session', 'file', 'out/a.pdf']);
  assert.deepEqual([...preview.data], [...png]);
  assert.deepEqual([preview.width, preview.pages, preview.uri], [9_000, 2, null]);

  reply = {data: png, width: 1, height: 1, pages: 0, uri: 'surface://docs/1'};
  assert.equal((await call('surfacesPreview', 'local-session', {kind: 'surface', value: 'surface://docs/1'}) as {uri: string}).uri, 'surface://docs/1');
  reply = null;
  assert.equal(await call('surfacesPreview', 'local-session', {kind: 'url', value: 'https://example.com'}), null);
  reply = {data: Buffer.from('not a picture'), width: 1, height: 1, pages: 0};
  await assert.rejects(call('surfacesPreview', 'local-session', {kind: 'file', value: 'a.png'}), /Invalid surface preview/);

  const calls = surfacesPreview.mock.callCount();
  await assert.rejects(call('surfacesPreview', null, {kind: 'file', value: 'a.png'}), /Invalid session ID/);
  await assert.rejects(call('surfacesPreview', 'local-session', {kind: 'file', value: '../a.png'}), /Invalid file path/);
  await assert.rejects(call('surfacesPreview', 'local-session', {kind: 'url', value: 'file:///etc/passwd'}), /Only http and https/);
  assert.equal(surfacesPreview.mock.callCount(), calls);
  assert.equal(surfacesOpenFile.mock.callCount(), 0);
});

test('session files open by their checked path and the answer must be a surface entry', async () => {
  const surfacesOpenSessionFile = mock.fn(async (_dir: string, _session: string, _path: string) => entry);
  const {call} = setup({surfacesOpenSessionFile}, async () => assert.fail('A session file needs no dialog'));

  assert.equal((await call('surfacesOpenSessionFile', 'local-session', './out/a.pdf') as {uri: string}).uri, 'surface://docs/1');
  assert.deepEqual(surfacesOpenSessionFile.mock.calls[0]!.arguments, ['/data', 'local-session', './out/a.pdf']);
  await assert.rejects(call('surfacesOpenSessionFile', 'local-session', '/tmp/../etc/passwd'), /Invalid file path/);
  await assert.rejects(call('surfacesOpenSessionFile', null, 'a.pdf'), /Invalid session ID/);
  assert.equal(surfacesOpenSessionFile.mock.callCount(), 1);
});
