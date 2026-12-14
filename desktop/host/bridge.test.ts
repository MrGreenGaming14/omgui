import assert from 'node:assert/strict';
import {EventEmitter} from 'node:events';
import {mock, test} from 'node:test';
import {RENDERER_URL_ARG, SESSION_CHANGES_CHANNEL, type AsyncApi} from '../shared/ipc';
import {createFastRefreshBridge, createOmguiBridge, createSessionChangesBridge, shouldExposeOmguiBridge} from './bridge';

const rendererURL = 'file:///desktop/dist/renderer/index.html';
const trustedArgv = [`${RENDERER_URL_ARG}${rendererURL}`];
const terminal = '00000000-0000-4000-8000-000000000001';
const ticket = '0123456789abcdef0123456789abcdef';
const peer = 'a'.repeat(64);
const sandboxRevision = 'b'.repeat(64);
const surface = 'surface://browser/1';
const buttonContext = {
  session: null, busy: false, project: null, cwd: '', profile: 'work',
  theme: 'dark', tiles: ['chat'], draft: '',
};
const sandbox = {
  dockerImage: '', dockerNetwork: false, sshHosts: [], firecrackerKernel: '',
  firecrackerRootfs: '', vmDisk: '/test/guest disk.raw', vmKernel: '',
};

function bridge(isActive = false, borrow?: (action: string) => boolean) {
  let active = isActive;
  const invoke = mock.fn(async (..._args: unknown[]) => {});
  const api = createOmguiBridge({invoke, sendSync: () => assert.fail('Unexpected synchronous IPC')}, () => active, borrow);
  return {api, invoke, activate(value = true) { active = value; }};
}

type Call = {[K in keyof AsyncApi]: [route: K, ...args: Parameters<AsyncApi[K]>]}[keyof AsyncApi];

test('exposes desktop privileges only to the expected top-level renderer document', () => {
  assert.equal(shouldExposeOmguiBridge(true, rendererURL, trustedArgv), true);
  assert.equal(shouldExposeOmguiBridge(false, rendererURL, trustedArgv), false);
  assert.equal(shouldExposeOmguiBridge(true, rendererURL, []), false);
  for (const url of ['about:blank', `${rendererURL}?popup=true`, `${rendererURL}#popup`, 'file:///tmp/index.html']) {
    assert.equal(shouldExposeOmguiBridge(true, url, trustedArgv), false);
  }
});

test('ordinary renderer calls cannot invoke internal handshakes or source-only commands', () => {
  const {api} = bridge(true);
  for (const name of ['notesCloseReady', 'sessionChangesSnapshot', 'detachedGesture', 'toggleFastRefresh']) {
    assert.equal(Object.hasOwn(api, name), false, name);
  }
});

test('main-only operations cannot borrow a detached gesture', async () => {
  const borrow = mock.fn(() => true);
  const {api, invoke} = bridge(false, borrow);
  const calls: Call[] = [
    ['deleteSession', 'local'], ['readSessionImage', 'local', 'image.png'],
    ['accountsSignOut', {harness: 'omp', provider: 'anthropic'}, ticket],
    ['setBackgroundMode', true], ['quitApp'], ['copyFullOutput', 'session', 'session:9'],
    ['chooseNoteProject'], ['terminalStart', 'harbor', terminal], ['terminalSubmit', 'harbor', terminal, 'pwd'],
    ['processManagerInterrupt', '12'], ['processManagerPause', '12'], ['processManagerResume', '12'],
    ['processManagerRequestStop', '12'], ['processManagerConfirmStop', '12', ticket],
    ['importSession'], ['exportSession', 's1', 'native'], ['chooseProjectFolder'], ['setProjectFolder', 'Orchard'],
  ];
  for (const [route, ...args] of calls) {
    await assert.rejects(Reflect.apply(api[route], undefined, args), /user gesture/, route);
  }
  assert.equal(borrow.mock.callCount(), 0);
  assert.equal(invoke.mock.callCount(), 0);
});

test('gesture-gated controls cannot invoke the host without a gesture', async () => {
  const {api, invoke} = bridge();
  const calls: Call[] = [
    ['processManagerRustTrust'], ['processManagerRustRevoke', 0],
    ['surfacesOpenUrl', null, 'example.com'], ['surfacesOpenFile', null], ['surfacesConnect', null, 'localhost:5900', ''],
    ['surfacesOpenAvailable', null, surface], ['surfacesClose', null, surface], ['surfacesSetCapture', 'screencast'],
    ['surfacesOpenLink', null, 'surface://docs/1', 0, 0, 0],
    ['profilesExport', 'work'], ['profilesImport'], ['profilesOpenFolder'], ['profilesDelete', 'work'],
    ['peersCopyKey', peer], ['peersRemovePeer', peer], ['peersSendRemotePrompt', '1', 'hello'],
    ['peersRenewGrant', 'g1'], ['peersAnswerRemoteDecision', '1', 'd1', [], ''],
    ['remoteShellOpen', 'build-box'], ['remoteShellSubmit', '1', 'uptime'],
    ['sandboxRunApply', 3], ['sandboxSave', sandbox, sandboxRevision],
  ];
  for (const [route, ...args] of calls) {
    await assert.rejects(Reflect.apply(api[route], undefined, args), /user gesture/, route);
  }
  assert.equal(invoke.mock.callCount(), 0);
});

test('workload and Rust status reads and passive surface updates do not require activation', async () => {
  const {api, invoke} = bridge();
  await api.processManagerSnapshot();
  await api.processManagerRustStatus();
  await api.surfacesSnapshot('local-session', null, 0);
  await api.surfacesFrame(null, surface, 3, 1_000);
  await api.surfacesInput('local-session', surface, {kind: 'mouseMove', x: 4, y: 5});
  await api.surfacesRelease('local-session', surface);
  assert.deepEqual(invoke.mock.calls.map(call => call.arguments[0]), [
    'omgui:processManagerSnapshot', 'omgui:processManagerRustStatus', 'omgui:surfacesSnapshot',
    'omgui:surfacesFrame', 'omgui:surfacesInput', 'omgui:surfacesRelease',
  ]);
});

test('malformed calls are rejected before IPC even with a user gesture', async () => {
  const {api, invoke} = bridge(true);
  const cases: [keyof AsyncApi, RegExp, ...unknown[]][] = [
    ['setBackgroundMode', /Invalid background mode/, 'false'],
    ['quitApp', /expects 0 arguments/, true],
    ['copyFullOutput', /different session/, 'other', 'session:9'],
    ['listSessions', /expects 0 arguments/, '/tmp/other-profile'],
    ['listSessionPins', /expects 0 arguments/, '/tmp/other-profile'],
    ['setSessionPinned', /expects 2 arguments/, 'local-session', false, '/tmp/other-profile'],
    ['chooseNoteProject', /expects 0 arguments/, '/tmp/other-project'],
    ['saveProjectNote', /Invalid project note edit/, 'repo', 'a'.repeat(63) + '\n', 'note', true],
    ['terminalStart', /Invalid terminal handle/, 'harbor', '../bad'],
    ['terminalSubmit', /Run one line at a time/, 'harbor', terminal, 'one\ntwo'],
    ['projectDiff', /expects 1 arguments/, 'harbor', '/tmp'],
    ['readProjectFile', /Choose a project file/, 'harbor', []],
    ['listProjectFiles', /Invalid project file path/, 'harbor', ['..']],
    ['searchProjectFiles', /Invalid project file search query/, 'harbor', 'src/../calc.py'],
    ['jamSnapshot', /Invalid Jam revision/, 'local-session', '/tmp/other-profile', null, 0],
    ['jamAction', /Unknown Jam action/, 's', {kind: 'run', command: 'echo test'}],
    ['jamLibrary', /Invalid saved Jam name/, 's', {kind: 'open', name: '../escape'}],
    ['send', /Invalid prompt image/, 'local-session', 'Hello', ['/tmp/image.png']],
    ['withdrawQueuedMessage', /Invalid delivery receipt/, 'local-session', 'queue:1'],
    ['processManagerInterrupt', /Invalid workload group ID/, '0'],
    ['processManagerPause', /Invalid workload group ID/, '-1'],
    ['processManagerConfirmStop', /Invalid workload stop confirmation/, '12', 'bad-ticket'],
    ['processManagerRustTrust', /expects 0 arguments/, '/project', '/program', true],
    ['processManagerRustStatus', /expects 0 arguments/, '/project'],
    ['processManagerRustRevoke', /workspace index/, '/project'],
    ['surfacesOpenUrl', /Only http and https/, null, 'file:///etc/passwd'],
    ['surfacesOpenFile', /Invalid session ID/, '../escape'],
    ['surfacesClose', /Invalid surface/, null, '/etc/passwd'],
    ['surfacesConnect', /host:port/, null, 'host 5900', ''],
    ['surfacesInput', /Invalid surface input/, null, surface, {kind: 'mouseMove', x: 1, y: 2, command: 'calc'}],
    ['surfacesPage', /Invalid page scale/, null, 'surface://docs/1', 0, 0, 100],
    ['exportSession', /Invalid session export format/, 's1', 'html'],
    ['chooseProjectFolder', /expects 0 arguments/, '/tmp/other'],
    ['setProjectFolder', /Invalid project name/, ''],
    ['profilesExport', /expects 1 arguments/, 'work', '/tmp/out.omgui-profile'],
    ['profilesDelete', /Invalid profile slug/, 'con'],
    ['profilesImport', /expects 0 arguments/, 'C:/evil.omgui-profile'],
    ['peersCopyKey', /Invalid public key/, 'not-a-key'],
    ['peersOpenFolder', /Invalid public key/, 'bad-key', '/srv/share'],
    ['peersSaveFolderFile', /Invalid folder path/, '1', '../secret', ''],
    ['peersListFolder', /Invalid folder screen/, '0', 'docs'],
    ['remoteShellOpen', /Invalid remote host/, '/bin/sh'],
    ['remoteShellRead', /Invalid remote shell id/, '0', 0],
    ['peersIssueGrant', /between 1 and 87600 hours/,
      {peer, resource: 'folder', permission: 'view', ttlHours: 0, reshare: false, futureSessions: false, sshConfirmed: false}],
    ['sandboxRunApply', /expects 1 arguments/, 3, 'C:/other-checkout'],
    ['sandboxSave', /QEMU disk path/, {...sandbox, vmDisk: 'guest\u202Efile'}, sandboxRevision],
    ['profilesPrepareButton', /expects 3 arguments/, 'work', 'run', buttonContext, '/tmp'],
  ];
  for (const [route, error, ...args] of cases) {
    await assert.rejects(Reflect.apply(api[route], undefined, args), error, route);
  }
  assert.equal(invoke.mock.callCount(), 0);
});

test('Fast Refresh requires a gesture and never accepts a renderer-supplied server or path', async () => {
  const invoke = mock.fn(async (..._args: unknown[]) => {});
  let active = false;
  const refresh = createFastRefreshBridge({invoke}, false, () => active);
  await assert.rejects(refresh.toggle(), /user gesture/);
  active = true;
  await assert.rejects(Reflect.apply(refresh.toggle, undefined, ['http://localhost:9000']), /expects 0 arguments/);
  await refresh.toggle();
  assert.deepEqual(invoke.mock.calls.map(call => call.arguments), [['omgui:toggleFastRefresh']]);
});

test('starting live voice requires current user activation at every call', async () => {
  const {api, invoke, activate} = bridge();
  const start = () => api.voiceStart('local-session', ticket);
  await assert.rejects(start(), /requires a user gesture/);
  activate();
  await start();
  activate(false);
  await assert.rejects(start(), /requires a user gesture/);
  assert.deepEqual(invoke.mock.calls.map(call => call.arguments), [['omgui:voiceStart', 'local-session', ticket]]);
});

test('popup authorization cannot reach the host without a user gesture or a valid tile', () => {
  let active = false;
  const popupName = 'omgui-tile-chat-test';
  const sendSync = mock.fn((..._args: unknown[]) => popupName);
  const api = createOmguiBridge({invoke: async () => assert.fail('Unexpected asynchronous IPC'), sendSync}, () => active);
  assert.equal(api.authorizeTileWindow('chat'), null);
  active = true;
  assert.throws(() => Reflect.apply(api.authorizeTileWindow, undefined, ['file:///tmp/index.html']), /Invalid desktop tile/);
  assert.equal(api.authorizeTileWindow('chat'), popupName);
  assert.deepEqual(sendSync.mock.calls.map(call => call.arguments), [['omgui:authorizeTileWindow', 'chat']]);
});

test('Jam reads stay public but program review, library run, and library save require a gesture', async () => {
  const {api, invoke} = bridge();
  const review = {kind: 'review', run: 'r1', path: 'gate', token: '0123456789abcdef'} as const;
  await assert.rejects(api.jamAction('s', {...review, allow: true}), /user gesture/);
  await assert.rejects(api.jamAction('s', {...review, allow: false}), /user gesture/);
  await assert.rejects(api.jamLibrary('s', {kind: 'run', name: 'check', source: ''}), /user gesture/);
  await assert.rejects(api.jamLibrary('s', {kind: 'save', name: 'copy', from: 'check', source: ''}), /user gesture/);
  await api.jamAction('s', {kind: 'read', ids: ['p4']});
  await api.jamLibrary('s', {kind: 'open', name: 'check'});
  await api.jamSnapshot('local-session', '', null, 0);
  await api.jamSnapshot('local-session', 'root:12:18446744073709551615', 'run-1', 30_000);
  assert.deepEqual(invoke.mock.calls.map(call => call.arguments), [
    ['omgui:jamAction', 's', {kind: 'read', ids: ['p4']}],
    ['omgui:jamLibrary', 's', {kind: 'open', name: 'check'}],
    ['omgui:jamSnapshot', 'local-session', '', null, 0],
    ['omgui:jamSnapshot', 'local-session', 'root:12:18446744073709551615', 'run-1', 30_000],
  ]);
});

test('prompt sends preserve compact text IPC and the positions of optional attachments and steering', async () => {
  const {api, invoke} = bridge();
  const png = Uint8Array.of(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a);
  const ppt = {name: 'deck.ppt', bytes: Uint8Array.of(0xd0, 0xcf, 0x11, 0xe0)};
  await api.send('local-session', 'Hello');
  await api.send('local-session', '', [png]);
  await api.send('local-session', 'Next', undefined, 'queue');
  await api.send('local-session', 'Instead', [png], 'steer', [ppt], '42');
  await api.send('local-session', 'Inspect', [png], 'queue', [ppt]);
  assert.deepEqual(invoke.mock.calls.map(call => call.arguments), [
    ['omgui:send', 'local-session', 'Hello'],
    ['omgui:send', 'local-session', '', [png]],
    ['omgui:send', 'local-session', 'Next', undefined, 'queue'],
    ['omgui:send', 'local-session', 'Instead', [png], 'steer', [ppt], '42'],
    ['omgui:send', 'local-session', 'Inspect', [png], 'queue', [ppt]],
  ]);
});

test('preload preserves the session-bound arguments for retained output and queue withdrawal', async () => {
  const {api, invoke} = bridge(true);
  const receipt = 'aabbccdd-eeff-0000-1111-222233334444';
  await api.copyFullOutput('session', 'session:9');
  await api.withdrawQueuedMessage('local-session', receipt);
  assert.deepEqual(invoke.mock.calls.map(call => call.arguments), [
    ['omgui:copyFullOutput', 'session', 'session:9'], ['omgui:withdrawQueuedMessage', 'local-session', receipt],
  ]);
});

test('detached input authorizes only the granted action and is not consulted for main activation', async () => {
  const borrow = mock.fn((action: string) => action === 'surfacesOpenFile');
  const {api, invoke, activate} = bridge(false, borrow);
  await api.surfacesOpenFile(null);
  await assert.rejects(api.surfacesOpenUrl(null, 'example.com'), /requires a user gesture/);
  activate();
  await api.peersCopyKey(peer);
  assert.deepEqual(borrow.mock.calls.map(call => call.arguments), [['surfacesOpenFile'], ['surfacesOpenUrl']]);
  assert.deepEqual(invoke.mock.calls.map(call => call.arguments), [
    ['omgui:surfacesOpenFile', null], ['omgui:peersCopyKey', peer],
  ]);
});

test('a failing detached gesture lookup rejects instead of reaching privileged IPC', async () => {
  const {api, invoke} = bridge(false, () => { throw new Error('the popup closed'); });
  await assert.rejects(api.profilesDelete('work'), /requires a user gesture/);
  assert.equal(invoke.mock.callCount(), 0);
});

test('preparing a profile button accepts main activation or the Buttons tile gesture', async () => {
  let detachedAllowed = false;
  const borrow = mock.fn((action: string) => detachedAllowed && action === 'profilesPrepareButton');
  const {api, invoke, activate} = bridge(false, borrow);
  const prepare = () => api.profilesPrepareButton('work', 'run', buttonContext);
  await assert.rejects(prepare(), /requires a user gesture/);
  activate();
  await prepare();
  activate(false);
  detachedAllowed = true;
  await prepare();
  assert.deepEqual(borrow.mock.calls.map(call => call.arguments), [['profilesPrepareButton'], ['profilesPrepareButton']]);
  assert.deepEqual(invoke.mock.calls.map(call => call.arguments), [
    ['omgui:profilesPrepareButton', 'work', 'run', buttonContext],
    ['omgui:profilesPrepareButton', 'work', 'run', buttonContext],
  ]);
});

test('session subscriptions reconcile a push before the initial reply, then see failure and recovery', async () => {
  const events = new EventEmitter();
  const initial = Promise.resolve({revision: 0, changes: null});
  const watch = createSessionChangesBridge({
    invoke: () => initial, on: events.on.bind(events), removeListener: events.removeListener.bind(events),
  });
  const seen: unknown[] = [];
  const stop = watch(changes => seen.push(changes));
  const delta = {cursor: 'one', resync: false, changed: ['edited'], removed: []};
  events.emit(SESSION_CHANGES_CHANNEL, {}, {revision: 1, changes: delta});
  await initial;
  const baseline = {cursor: 'one', resync: true, changed: [], removed: []};
  assert.deepEqual(seen, [baseline]);

  const recovery = {cursor: 'two', resync: true, changed: [], removed: []};
  events.emit(SESSION_CHANGES_CHANNEL, {}, {revision: 2, changes: null});
  events.emit(SESSION_CHANGES_CHANNEL, {}, {revision: 3, changes: recovery});
  assert.deepEqual(seen, [baseline, null, recovery]);

  const latest = {cursor: 'three', resync: true, changed: [], removed: []};
  events.emit(SESSION_CHANGES_CHANNEL, {}, {revision: 5, changes: {...delta, cursor: 'three'}});
  events.emit(SESSION_CHANGES_CHANNEL, {}, {revision: 4, changes: null});
  assert.deepEqual(seen, [baseline, null, recovery, latest]);
  stop();
});

test('disposing one session subscription suppresses its late reply without closing the other subscription', async () => {
  const events = new EventEmitter();
  const snapshot = {cursor: 'one', resync: true, changed: [], removed: []};
  const initial = Promise.resolve({revision: 1, changes: snapshot});
  const watch = createSessionChangesBridge({
    invoke: () => initial, on: events.on.bind(events), removeListener: events.removeListener.bind(events),
  });
  const disposed: unknown[] = [];
  const stopFirst = watch(changes => disposed.push(changes));
  const seen: unknown[] = [];
  const stopLast = watch(changes => seen.push(changes));
  stopFirst();
  await initial;

  const delta = {cursor: 'two', resync: false, changed: ['edited'], removed: []};
  events.emit(SESSION_CHANGES_CHANNEL, {}, {revision: 2, changes: delta});
  assert.deepEqual(disposed, []);
  assert.deepEqual(seen, [snapshot, delta]);

  stopLast();
  assert.equal(events.listenerCount(SESSION_CHANGES_CHANNEL), 0);
});
