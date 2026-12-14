import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {EventEmitter} from 'node:events';
import {mkdtemp, realpath, rm, symlink, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test, type TestContext} from 'node:test';
import type {BrowserWindow, MessageBoxOptions} from 'electron';
import {createOmguiBridge} from './bridge';
import type {DesktopHandle} from './feature-host';
import {registerProcessManager, type ProcessManagerNative} from './processManager';

function setup(t: TestContext, workspace = join(tmpdir(), 'unused-rust-workspace'), executable = join(workspace, 'rust-analyzer')) {
  const prior = process.env.OMGUI_BROKER_RUST_ANALYZER;
  delete process.env.OMGUI_BROKER_RUST_ANALYZER;
  t.after(() => {
    if (prior === undefined) delete process.env.OMGUI_BROKER_RUST_ANALYZER;
    else process.env.OMGUI_BROKER_RUST_ANALYZER = prior;
  });
  const contents = Object.assign(new EventEmitter(), {mainFrame: {}, isDestroyed: () => false});
  const window = {webContents: contents, isDestroyed: () => false} as unknown as BrowserWindow;
  const handlers = new Map<string, (...args: unknown[]) => Promise<unknown>>();
  const handle: DesktopHandle = (request, run) => {
    handlers.set(request.channel, async (...args) => run(window, ...request.parse(args)));
  };
  const trust = t.mock.fn(async (..._args: string[]) => {});
  const revoke = t.mock.fn(async (..._args: string[]) => {});
  const native = {
    processManagerRustStatus: async () => JSON.stringify({
      state: 'ready', reason: 'Waiting for a request', workspaces: [workspace], executable, servers: 0, consumers: 0,
    }),
    processManagerRustTrust: trust,
    processManagerRustRevoke: revoke,
  } as Partial<ProcessManagerNative>;
  const choices: (string | null)[] = [workspace, executable];
  const prompts: MessageBoxOptions[] = [];
  const state = {confirm: async () => 1, quitting: false};
  registerProcessManager(handle, native as ProcessManagerNative, 'data', {
    async showOpenDialog(parent, options) {
      assert.equal(parent, window);
      assert.deepEqual(options.properties, [choices.length === 2 ? 'openDirectory' : 'openFile']);
      const selected = choices.shift();
      return {canceled: !selected, filePaths: selected ? [selected] : []};
    },
    async showMessageBox(parent, options) {
      assert.equal(parent, window);
      prompts.push(options);
      return {response: await state.confirm(), checkboxChecked: false};
    },
  }, () => state.quitting);
  const invoke = async (channel: string, ...args: unknown[]) => {
    const handler = handlers.get(channel);
    assert.ok(handler, channel);
    return handler(...args);
  };
  const api = createOmguiBridge({invoke, sendSync: () => assert.fail()}, () => true);
  return {api, choices, contents, executable, invoke, native, prompts, revoke, state, trust, workspace};
}

async function selectedPaths(t: TestContext, withExecutable: boolean) {
  const workspace = await realpath(await mkdtemp(join(tmpdir(), 'rust-sharing-')));
  t.after(() => rm(workspace, {recursive: true, force: true}));
  const executable = join(workspace, process.platform === 'win32' ? 'rust-analyzer.exe' : 'rust-analyzer');
  if (withExecutable) await writeFile(executable, 'selected binary', {mode: 0o700});
  return [workspace, executable] as const;
}

test('only a native review of both resolved paths and the file digest can grant trust', async t => {
  const [workspace, executable] = await selectedPaths(t, true);
  const {api, choices, invoke, prompts, state, trust} = setup(t, workspace, executable);
  await assert.rejects(invoke('omgui:processManagerRustTrust', workspace, executable), /expects 0 arguments/);
  if (process.platform !== 'win32') {
    const alias = join(workspace, 'alias');
    await symlink(executable, alias);
    choices[1] = alias;
  }
  state.confirm = async () => {
    // A replacement must not silently change the digest native is asked to recheck.
    await writeFile(executable, 'replacement');
    return 1;
  };
  await api.processManagerRustTrust();
  const digest = createHash('sha256').update('selected binary').digest('hex');
  assert.equal(prompts[0].defaultId, 0);
  assert.equal(prompts[0].cancelId, 0);
  for (const text of [workspace, executable, digest, 'Cargo build scripts', 'procedural macros']) {
    assert.ok(prompts[0].detail?.includes(text));
  }
  assert.deepEqual(trust.mock.calls.map(call => call.arguments), [['data', workspace, executable, digest]]);
});

test('cancelled pickers and wrong executable names never reach approval', async t => {
  const [workspace, executable] = await selectedPaths(t, false);
  const {api, choices, prompts, trust} = setup(t, workspace, executable);
  choices[1] = null;
  await api.processManagerRustTrust();
  choices.push(workspace, workspace);
  await assert.rejects(api.processManagerRustTrust(), /rust-analyzer/);
  choices.push(null, executable);
  await api.processManagerRustTrust();
  assert.equal(prompts.length, 0);
  assert.equal(trust.mock.callCount(), 0);
});

test('cancel, navigation and shutdown invalidate a pending approval; concurrent reviews are refused', async t => {
  const [workspace, executable] = await selectedPaths(t, true);
  const {api, choices, contents, state, trust} = setup(t, workspace, executable);
  state.confirm = async () => 0;
  await api.processManagerRustTrust();
  choices.push(workspace, executable);
  state.confirm = async () => {
    await assert.rejects(api.processManagerRustRevoke(0), /already open/);
    contents.emit('did-start-navigation');
    return 1;
  };
  await api.processManagerRustTrust();
  choices.push(workspace, executable);
  state.confirm = async () => { state.quitting = true; return 1; };
  await api.processManagerRustTrust();
  assert.equal(trust.mock.callCount(), 0);
});

test('override disables new trust but permits confirmed revocation from the native list', async t => {
  const {api, choices, executable, prompts, revoke, state, workspace} = setup(t);
  process.env.OMGUI_BROKER_RUST_ANALYZER = executable;
  assert.equal((await api.processManagerRustStatus()).environmentOverride, true);
  await assert.rejects(api.processManagerRustTrust(), /Unset OMGUI_BROKER/);
  assert.equal(choices.length, 2);
  await assert.rejects(api.processManagerRustRevoke(1), /no longer trusted/);
  state.confirm = async () => 0;
  await api.processManagerRustRevoke(0);
  assert.equal(revoke.mock.callCount(), 0);
  assert.ok(prompts[0].detail?.includes(workspace));
  state.confirm = async () => 1;
  await api.processManagerRustRevoke(0);
  assert.deepEqual(revoke.mock.calls[0].arguments, ['data', workspace]);
});

test('missing native trust support cannot present an actionable sharing status or prompt', async t => {
  const {api, choices, native} = setup(t);
  delete native.processManagerRustTrust;
  native.processManagerRustStatus = async () => assert.fail('unavailable support must not read native status');
  await assert.rejects(api.processManagerRustStatus(), /Update the desktop/);
  await assert.rejects(api.processManagerRustTrust(), /Update the desktop/);
  assert.equal(choices.length, 2);
});
