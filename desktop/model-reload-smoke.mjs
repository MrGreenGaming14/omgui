// Run with `node model-reload-smoke.mjs` after build:native. Uses stock OMP,
// an isolated agent directory and a loopback-only OpenAI-compatible responder.
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdir, mkdtemp, readFile, rm, writeFile} from 'node:fs/promises';
import {createServer} from 'node:http';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';

if (process.argv[2] !== '--isolated') {
  const home = await mkdtemp(join(tmpdir(), 'omgui-models-'));
  try {
    const run = spawnSync(process.execPath, [import.meta.filename, '--isolated'], {
      cwd: home, stdio: 'inherit', timeout: 90000,
      env: {PATH: process.env.PATH, HOME: home, PI_CODING_AGENT_DIR: join(home, 'agent'), LAB_KEY: 'local-fixture'},
    });
    if (run.error) throw run.error;
    process.exitCode = run.status ?? 1;
  } finally { await rm(home, {recursive: true, force: true}); }
} else {
  const native = createRequire(import.meta.url)('./native/omgui_app.node');
  const data = join(process.cwd(), 'data');
  const workspace = join(process.cwd(), 'workspace');
  const agent = process.env.PI_CODING_AGENT_DIR;
  const file = join(agent, 'models.yml');
  await Promise.all([data, workspace, agent].map(dir => mkdir(dir)));
  const firstTurn = Promise.withResolvers();
  const calls = [];
  const server = createServer(async (req, res) => {
    if (req.url !== '/v1/chat/completions') return res.writeHead(404).end();
    let body = '';
    for await (const chunk of req) body += chunk;
    const {model} = JSON.parse(body);
    calls.push({model, keyed: req.headers.authorization === 'Bearer local-fixture'});
    res.writeHead(200, {'Content-Type': 'text/event-stream'});
    const send = (delta, finish_reason) => res.write(`data: ${JSON.stringify({id:'local', model, object:'chat.completion.chunk', created:1, choices:[{index:0, delta, finish_reason}]})}\n\n`);
    send({role:'assistant', content:`answer from ${model}`}, null);
    // OMP can also request a title on the same model. Release all such
    // requests together, including ones arriving after the main response.
    if (model === 'alpha') await firstTurn.promise;
    send({}, 'stop');
    res.end('data: [DONE]\n\n');
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const url = `http://127.0.0.1:${server.address().port}/v1`;
  const start = model => native.startSession(data, 'omp', workspace, JSON.stringify({model}));
  const controls = async id => JSON.parse(await native.sessionControls(data, id, 'omp', true, null));
  const until = async check => {
    for (let i = 0; i < 200; ++i) { if (await check()) return; await delay(50); }
    assert.fail(`Timed out: ${check}`);
  };
  const done = async (id, model) => until(async () => {
    const chat = JSON.parse(await native.transcript(data, id));
    return !chat.working && chat.messages.some(m => m.text?.includes(`answer from ${model}`));
  });
  try {
    await writeFile(join(agent, 'config.yml'), 'modelRoles:\n  default: lab/alpha\n');
    await writeFile(file, `providers:\n  lab:\n    baseUrl: ${url}\n    api: openai-completions\n    auth: none\n    models:\n      - id: alpha\n`);
    const live = await start('lab/alpha');
    const before = JSON.parse(await native.modelsSettings(data));
    assert.equal((await controls(live)).model, 'lab/alpha');
    assert.equal((await native.send(data, live, 'First')).state, 'accepted');
    await until(async () => calls.some(c => c.model === 'alpha') && JSON.parse(await native.transcript(data, live)).working);
    const value = {id:'second', baseUrl:url, api:'openai-completions', auth:'apiKey', apiKeyEnv:'LAB_KEY', models:['bravo']};
    const saved = JSON.parse(await native.modelsEdit(data, before.revision, JSON.stringify({kind:'customProvider', value})));
    assert.ok(saved.models.some(m => m.selector === 'second/bravo'), saved.catalogError);
    const current = await controls(live);
    assert.equal(current.model, 'lab/alpha');
    assert.ok(current.models.some(m => m.id === 'second/bravo'), current.modelUnavailable ?? JSON.stringify(current.models.map(m => m.id)));
    firstTurn.resolve();
    await done(live, 'alpha');
    await native.sessionControlsSet(data, live, JSON.stringify({kind:'model', value:'second/bravo'}));
    assert.equal((await controls(live)).model, 'second/bravo');
    assert.equal((await native.send(data, live, 'Second')).state, 'accepted');
    await done(live, 'bravo');
    assert.ok(calls.some(c => c.model === 'bravo' && c.keyed));
    const good = await readFile(file, 'utf8');
    await writeFile(file, 'providers: [');
    await assert.rejects(native.modelsCatalog(data), /models.yml/);
    await assert.rejects(controls(live), /models.yml/);
    await writeFile(file, good.replace('apiKey: LAB_KEY', 'apiKey: null'));
    await assert.rejects(native.modelsCatalog(data), /models.yml/);
    await writeFile(file, good.replace('bravo', 'charlie'));
    for (const id of [live, null]) {
      const picker = await controls(id);
      assert.ok(picker.models.some(m => m.id === 'second/charlie'), picker.modelUnavailable);
      assert.ok(!picker.models.some(m => m.id === 'second/bravo'));
    }
    const fresh = await start('second/charlie');
    assert.equal((await native.send(data, fresh, 'Third')).state, 'accepted');
    await done(fresh, 'charlie');
    assert.ok(calls.some(c => c.model === 'charlie' && c.keyed));
    const removed = JSON.parse(await native.modelsEdit(data, JSON.parse(await native.modelsSettings(data)).revision,
      JSON.stringify({kind:'removeCustomProvider', id:'second'})));
    assert.ok(!removed.models.some(m => m.selector.startsWith('second/')));
    assert.ok(!(await controls(live)).models.some(m => m.id.startsWith('second/')));
    console.log('Stock OMP: in-flight turn, live switch, YAML recovery, draft and fresh chat passed.');
  } finally {
    firstTurn.resolve();
    server.close();
    server.closeAllConnections();
    await native.shutdown(data);
  }
}
