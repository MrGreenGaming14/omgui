import {fileURLToPath} from 'node:url';
import assert from 'node:assert/strict';
import {test} from 'node:test';
import {Worker as Thread} from 'node:worker_threads';
import {buildSync} from 'esbuild';
import {WorkerHost} from '../renderer/workerHost';
import {transform} from './transform';
import type {Render} from '../shared/protocol';

const source = (body: string) => 'function init(params, saved){' + body + '}' +
  'function view(state){return ui.text(JSON.stringify(state))} function update(state){return state}';
const request = (body: string): Render => ({instance: 'probe', source: source(body), sessionRead: false,
  saved: null, snapshot: null, event: null});

for (const body of ['async function x(){}', 'return (async()=>{}).constructor', 'return import("node:fs")',
  'let __tileMeter = () => {}', 'const \\u005f_tileMeter = () => {}', 'try {while(1){}} catch {}', 'return f?.()']) {
  test('rejects ' + body, () => assert.throws(() => transform(source(body)), SyntaxError));
}

test('shared Worker isolates compartments and recovers host state after a hard deadline', async t => {
  const bundle = buildSync({entryPoints: [fileURLToPath(new URL('./tile-host.worker.ts', import.meta.url))],
    banner: {js: '"use strict";'}, bundle: true, platform: 'browser', format: 'iife', write: false, target: 'es2022', minify: true}).outputFiles[0].text;
  const threads: Thread[] = [];
  const host = new WorkerHost(() => {
    const thread = new Thread(`
      "use strict";
      const {parentPort} = require('node:worker_threads');
      global.process = undefined;
      global.self = {postMessage: data => parentPort.postMessage(data)};
      parentPort.on('message', data => self.onmessage({data}));
      ${bundle}`, {eval: true});
    threads.push(thread);
    const port = thread as unknown as Worker;
    thread.on('message', data => port.onmessage?.(new MessageEvent('message', {data})));
    thread.on('error', error => port.onerror?.({message: error.message} as ErrorEvent));
    return port;
  });
  t.after(async () => { await Promise.all(threads.map(thread => thread.terminate())); });
  const healthy = {...request('return [saved, typeof ({}).leak, typeof [].leak]'), instance: 'healthy', saved: 'safe'};
  const check = async () => assert.equal((await host.render(healthy)).node.props?.text, '["safe","undefined","undefined"]');
  await check();
  const names = ['globalThis', 'self', 'window', 'document', 'process', 'require', 'setTimeout', 'setInterval', 'queueMicrotask',
    'fetch', 'XMLHttpRequest', 'WebSocket', 'importScripts', 'Worker', 'postMessage', 'eval', 'Function', 'AsyncFunction',
    'GeneratorFunction', 'Compartment', 'Promise', 'SharedArrayBuffer', 'WebAssembly'];
  const absent = request('return [' + names.map(name => 'typeof ' + name) + ',typeof (function(){return this})()]');
  assert.equal((await host.render(absent)).node.props?.text, JSON.stringify(Array(names.length + 1).fill('undefined')));
  host.release('probe');
  const top = 'const root = this;' + source('return [typeof root?.process, typeof root?.eval, typeof root?.fetch]');
  assert.equal((await host.render({...absent, source:top})).node.props?.text, JSON.stringify(Array(3).fill('undefined')));
  host.release('probe');
  const probe = async (body: string, pattern: RegExp) => {
    await assert.rejects(host.render(request(body)), pattern, body);
    await check();
    assert.equal(threads.length, 1);
  };
  for (const expr of ['(0,eval)', 'Function', '({}).constructor.constructor', 'ui.text.constructor',
    '(function*(){}).constructor', 'Object.getPrototypeOf(()=>{}).constructor']) {
    await probe('return ' + expr + '("return globalThis")()', /not a function|not defined|constructor|eval/i);
  }
  for (const target of ['Object', 'Array']) await probe(target + '.prototype.leak = true', /extensible|read only|frozen/);
  for (const body of ['while(true);', 'for(;;) continue', 'do {} while(true)',
    'function recurse(){return recurse()} return recurse()', '[1].map(() => {while(true){}})',
    'const a = {get value(){return this.value}}; return a.value']) await probe(body, /budget/);
  for (const body of ['return "x".repeat(100000000)', 'return new Array(100000000).fill("x")',
    'let s = "x"; for (let i = 0; i < 30; i++) s += s; return s', 'const a = []; a.length = 100000000; return a']) {
    await probe(body, /too large/);
  }
  await probe('throw Object.defineProperty(new Error(), "message", {get(){while(true){}}})', /execution failed/);
  await probe('const a = []; a.length = 2; a.extra = true; return a', /Unsupported tile result/);
  const event = {kind:'press', id:'button', value:null} as const;
  const initialize: NonNullable<Render['initialize']> = {
    protocol: 1, grants: [], settings: {}, manifest: {
      manifest: 1, id: 'tile-query', title: 'Query', version: '1', enabledByDefault: true, trust: 'local',
      entry: {runtime: 'js', main: 'query.ts'}, permissions: ['sessions.read', 'exec.gated'],
      contributes: {tiles: [{id:'tile-query', title:'Query', view:{kind:'tree', entry:'query.ts'}}]},
    },
  };
  const sessionQuery = {...request('return null'), event, instance: 'query', initialize, source:
    'function init(){return null} function view(s){return ui.text(JSON.stringify(s))}' +
    'function update(state,e){if(e.kind==="effect_result")return [e.id,e.value];' +
    'return {state,effects:[host.call("sessions.read",{session:"abc"})]}}'};
  await assert.rejects(host.render({...sessionQuery, initialize: {...initialize, protocol: 2 as 1}}), /Unsupported Host RPC/);
  const port = {
    active: () => true,
    session: 'abc',
    subscribed: () => assert.fail('Read must not subscribe'),
    execute: async () => { throw new Error('Unexpected execution'); },
    async rpc(frame: string) {
      const {id, ...call} = JSON.parse(frame);
      assert.deepEqual(call, {jsonrpc:'2.0', method:'sessions.read', params:{session:'abc'}});
      return {jsonrpc:'2.0' as const, id, result:{seq:3}};
    },
  };
  assert.equal((await host.render(sessionQuery, undefined, port)).node.props?.text, '["sessions.read",{"seq":3}]');
  const denied = await host.render(sessionQuery, undefined, {...port, rpc: async frame => ({jsonrpc:'2.0',
    id: JSON.parse(frame).id, error:{code:-32000, message:'sessions.read denied'}})});
  assert.equal(denied.node.props?.text, '["sessions.read",{"ok":false,"error":"sessions.read denied"}]');
  const task = {...sessionQuery, instance:'task',
    source: sessionQuery.source.replace('host.call("sessions.read",{session:"abc"})', 'fx.task("pwd","pwd")')};
  const reviewed: string[] = [];
  const run = {...port, async execute(target: string, command: string) {
    reviewed.push(target + ':' + command);
    return {ok:true, stdout:'/workspace'};
  }};
  assert.equal((await host.render(task, undefined, run)).node.props?.text, '["pwd",{"ok":true,"stdout":"/workspace"}]');
  await host.render({...task, event: {kind:'change', id:'text', value:'pwd'}}, undefined, run);
  assert.deepEqual(reviewed, ['abc:pwd']);
  await check();
  const regex = {...request('return saved'), saved: 'before', source: source('return saved').replace(
    'update(state){return state}', 'update(state){return /^(a+)+$/.test("a".repeat(50)+"!")}')};
  assert.equal((await host.render(regex)).node.props?.text, '"before"');
  await assert.rejects(host.render({...regex, event}, 100), /deadline/);
  await check();
  assert.equal(threads.length, 2);
  assert.equal((await host.render(regex)).node.props?.text, '"before"');
  const session = {...request('return saved'), instance: 'session', sessionRead: true,
    source: 'let leak; function init(){return "local"} function subscriptions(){return [sub.session_events("chat")]}' +
      'function update(s,e){leak=e.value.session;return {state:leak,effects:[fx.persist(leak)]}} function view(s){return ui.text(leak??s)}',
    snapshot: {session:'secret', status:'idle', busy:false, messages:[]}};
  const result = await host.render(session);
  assert.equal(result.node.props?.text, 'secret');
  assert.equal(result.persist, undefined);
  await assert.rejects(host.render({...session, event}), /read-only/);
  assert.equal((await host.render({...session, snapshot:null})).node.props?.text, 'local');
  const forbidden = {...request('return 1'), instance:'bad', source:source('return 1').replace(
    'update(state){return state}', 'update(state){return {state,effects:[fx.notify("hi")]}}'), event};
  await assert.rejects(host.render(forbidden), /Only local state/);
});
