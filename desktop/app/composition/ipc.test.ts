import {parseTileNode, parseUserTileReview, parseUserTiles} from '../../features/user-tiles/shared/wiring';
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  assertRendererSender, MAX_LAYOUT_BYTES, parseStoredLayout,
  bridgeRequests, requests, tileWindowPolicy,
} from './ipc';

const expectedURL = 'file:///app/desktop/dist/renderer/index.html';

const sessionId = 'session-id';

test('rejects a sender that is not the expected main frame, even at the right URL', () => {
  assert.throws(() => assertRendererSender(false, expectedURL, expectedURL), /Unauthorized/);
});

test('requires the exact local renderer URL for the expected main frame', () => {
  assertRendererSender(true, expectedURL, expectedURL);
  for (const url of [undefined, 'about:blank', `${expectedURL}?view=history`, `${expectedURL}#history`, 'file:///elsewhere/index.html']) {
    assert.throws(() => assertRendererSender(true, url, expectedURL), /Unauthorized/);
  }
});

test('project deletion takes exactly one project name', () => {
  assert.deepEqual(requests.deleteProject.parse(['Station']), ['Station']);
  assert.throws(() => requests.deleteProject.parse([]), /arguments/);
  assert.throws(() => requests.deleteProject.parse(['Station', 'Orchard']), /arguments/);
});

test('rejects unexpected IPC arguments, including a renderer-supplied project or data directory', () => {
  const unexpected = [
    [requests.listSessions, ['/tmp/session-store']],
    [requests.listSessionPins, ['/tmp/session-store']],
    [requests.setSessionPinned, [sessionId]],
    [requests.setSessionPinned, [sessionId, false, '/tmp/session-store']],
    [requests.renameSession, [sessionId, 'Name', '/tmp/session-store']],
    [requests.moveSession, [sessionId]],
    [requests.deleteSession, [sessionId, '/tmp/session-store']],
    [requests.harnesses, [undefined]],
    [requests.transcript, []],
    [requests.transcript, [sessionId, '/tmp/session-store']],
    [requests.send, [sessionId]],
    [requests.send, [sessionId, 'Hello', [], 'steer', [], '42', '/tmp/session-store']],
    [requests.reconnectSession, [sessionId, 'do not send this draft']],
    [requests.awaitDelivery, [sessionId, 'aabbccdd-eeff-0000-1111-222233334444', '/tmp/session-store']],
    [requests.withdrawQueuedMessage, [sessionId, 'aabbccdd-eeff-0000-1111-222233334444', '/tmp/session-store']],
    [requests.interrupt, []],
    [requests.answer, [sessionId, '1', ['deny'], '', '/tmp/session-store']],
    [requests.loadLayout, ['/tmp/layout.json']],
    [requests.saveLayout, [{}, '/tmp/layout.json']],
    [bridgeRequests.authorizeTileWindow, ['sidebar', 'file:///elsewhere/index.html']],
    [requests.userTiles, [null, '/tmp/tile-store']],
    [requests.userTilePreview, ['fn view(s, c) { 0 }', true, '/tmp/tile-store']],
    [requests.saveUserTile, [{}, '/tmp/tile-store']],
    [requests.grantUserTile, ['counter', true, 'renderer-supplied-review']],
    [requests.runUserTile, ['counter', null, null, 'a'.repeat(64), '/tmp/tile-store']],
  ] as const;
  for (const [request, args] of unexpected) {
    assert.throws(() => request.parse(args), /arguments/);
  }
  assert.throws(() => requests.startSession.parse(['omp', '/tmp/project']), /launch choices/);
});

const layout = {
  root: { type: 'pane', id: 'session', tabs: ['chat', 'composer'], active: 'chat' },
  focus: 'session',
  locked: false,
  maximized: null,
};

test('saves a valid layout but rejects malformed or unbounded layout IPC payloads', () => {
  assert.deepEqual(requests.saveLayout.parse([layout]), [layout]);
  const malformed = [
    null,
    JSON.stringify(layout),
    { ...layout, focus: 'missing' },
    { ...layout, root: { ...layout.root, active: 'decisions' } },
    { ...layout, root: { ...layout.root, tabs: ['chat', 'chat'] } },
    { ...layout, root: { ...layout.root, id: 'x'.repeat(MAX_LAYOUT_BYTES) } },
    { ...layout, path: '/tmp/other-config' },
  ];
  for (const value of malformed) assert.throws(() => requests.saveLayout.parse([value]), /Invalid desktop layout/);
});

test('preserves the original placement of a hidden pane in storage and IPC', () => {
  const withHidden = {
    ...layout,
    hidden: [{
      type: 'pane', id: 'rail', tabs: ['sidebar'], active: 'sidebar',
      placement: { split: 'workspace', beside: 'session', axis: 'row', ratio: 0.21, after: false },
    }],
  };
  assert.deepEqual(requests.saveLayout.parse([withHidden]), [withHidden]);
  assert.deepEqual(parseStoredLayout(Buffer.from(JSON.stringify(withHidden))), withHidden);
});

test('corrupt and oversized stored layouts fall back without accepting a partial layout', () => {
  const json = JSON.stringify(layout);
  assert.deepEqual(parseStoredLayout(Buffer.from(json)), layout);
  assert.equal(parseStoredLayout(Buffer.alloc(0)), null);
  assert.equal(parseStoredLayout(Buffer.from(json.slice(0, -1))), null);
  assert.equal(parseStoredLayout(Buffer.from(JSON.stringify({ ...layout, maximized: 'missing' }))), null);
  assert.equal(parseStoredLayout(Buffer.from(json.padEnd(MAX_LAYOUT_BYTES + 1))), null);
});

const blankPopup = { url: 'about:blank', frameName: 'omgui-tile-chat', features: '', disposition: 'foreground-tab' };

test('opens only a granted tile window and consumes that grant once', () => {
  const policy = tileWindowPolicy();
  assert.equal(policy.take(blankPopup, 0), null);
  const frameName = policy.authorize('chat', 'only-once', 1);
  assert.equal(policy.take({ ...blankPopup, frameName }, 2), 'chat');
  assert.equal(policy.take({ ...blankPopup, frameName }, 2), null);
  const expired = policy.authorize('chat', 'too-old', 3);
  assert.equal(policy.take({ ...blankPopup, frameName: expired }, 10_000), null);
  assert.throws(() => bridgeRequests.authorizeTileWindow.parse(['../sidebar']), /Invalid desktop tile/);
});

test('denies alternate popup targets, dangerous options and form or download windows even with a grant', () => {
  const policy = tileWindowPolicy();
  for (const changes of [
    { frameName: '_blank' },
    { url: expectedURL },
    { url: 'about:blank#somewhere' },
    { url: 'https://example.com/' },
    { features: 'noopener,nodeIntegration=yes,webviewTag=yes' },
    { disposition: 'save-to-disk' },
    { postBody: {} },
  ]) {
    const frameName = policy.authorize('chat', 'tile', 1);
    assert.equal(policy.take({ ...blankPopup, frameName, ...changes }, 2), null);
    assert.equal(policy.take({ ...blankPopup, frameName }, 2), null);
  }
});

test('rejects empty, oversized and nonlocal IDs on session requests', () => {
  for (const id of [null, 42, '', '.', '..', '.hidden', '../session', 'a/b', 'a\\b',
    'remote:peer:session', 'session\n', 'x'.repeat(129)]) {
    assert.throws(() => requests.transcript.parse([id]), /session ID/);
    assert.throws(() => requests.send.parse([id, 'Hello']), /session ID/);
    assert.throws(() => requests.reconnectSession.parse([id]), /session ID/);
    assert.throws(() => requests.interrupt.parse([id]), /session ID/);
    assert.throws(() => requests.setSessionPinned.parse([id, true]), /session ID/);
    assert.throws(() => requests.renameSession.parse([id, 'Name']), /session ID/);
    assert.throws(() => requests.moveSession.parse([id, null]), /session ID/);
    assert.throws(() => requests.deleteSession.parse([id]), /session ID/);
  }
  assert.deepEqual(requests.transcript.parse(['hello-1_2.v3']), ['hello-1_2.v3']);
});

test('delivery lookup and withdrawal require a session and the exact opaque receipt, not a path or row ID', () => {
  const receipt = 'aabbccdd-eeff-0000-1111-222233334444';
  for (const request of [requests.awaitDelivery, requests.withdrawQueuedMessage]) {
    assert.deepEqual(request.parse([sessionId, receipt]), [sessionId, receipt]);
    assert.throws(() => request.parse(['../session', receipt]), /session ID/);
    for (const invalid of [null, '', '../delivery', 'queue:1', `${receipt}\n`]) {
      assert.throws(() => request.parse([sessionId, invalid]), /Invalid delivery receipt/);
    }
  }
});

test('session pins require an explicit boolean and preserve unpin requests', () => {
  assert.deepEqual(requests.setSessionPinned.parse([sessionId, true]), [sessionId, true]);
  assert.deepEqual(requests.setSessionPinned.parse([sessionId, false]), [sessionId, false]);
  for (const value of [null, undefined, 0, 1, 'true', 'false', {}]) {
    assert.throws(() => requests.setSessionPinned.parse([sessionId, value]), /session pin state/);
  }
});

test('session titles are bounded and moves distinguish detaching from an invalid project', () => {
  assert.deepEqual(requests.renameSession.parse([sessionId, '  Orchard diary  ']), [sessionId, 'Orchard diary']);
  for (const title of ['', ' \t ', 'a\nb', '🌳'.repeat(1025)]) {
    assert.throws(() => requests.renameSession.parse([sessionId, title]), /session title/);
  }
  assert.deepEqual(requests.moveSession.parse([sessionId, null]), [sessionId, null]);
  assert.deepEqual(requests.moveSession.parse([sessionId, 'Release / plan']), [sessionId, 'Release / plan']);
  assert.throws(() => requests.moveSession.parse([sessionId, '']), /project name/);
});

test('rejects project paths and oversized or malformed harness names', () => {
  for (const harness of [null, '', '/tmp/omp', 'C:\\omp', '../omp', 'o mp', 'omp\n', 'x'.repeat(65)]) {
    assert.throws(() => requests.startSession.parse([harness]), /harness ID/);
  }
  assert.deepEqual(requests.startSession.parse(['omp2']), ['omp2']);
  assert.deepEqual(requests.startSession.parse(['omp2', undefined, 'Release / plan']), ['omp2', undefined, 'Release / plan']);
});

test('harnesses accepts no arguments or only the literal omp2 target', () => {
  assert.deepEqual(requests.harnesses.parse([]), []);
  assert.deepEqual(requests.harnesses.parse(['omp2']), ['omp2']);
  for (const args of [[undefined], ['omp'], ['OMP2'], [null], ['omp2', 'omp2'], ['omp2', undefined]]) {
    assert.throws(() => requests.harnesses.parse(args), /arguments/);
  }
});

test('rejects unbounded or malformed decision answers without coercing IDs or text', () => {
  for (const id of [1, '', '0', '01', '-1', '1\n', '18446744073709551616', '1'.repeat(100)]) {
    assert.throws(() => requests.answer.parse([sessionId, id, ['deny'], '']), /decision ID/);
  }
  for (const [values, reason] of [
    ['deny', ''],
    [[false], ''],
    [Array.from({ length: 257 }, () => 'x'), ''],
    [['x'.repeat(524_288), 'y'.repeat(524_289)], ''],
    [[], 'x'.repeat(1_048_577)],
    [['deny'], null],
  ] as const) {
    assert.throws(() => requests.answer.parse([sessionId, '1', values, reason]), /decision answer/);
  }
  const response = [sessionId, '18446744073709551615', ['deny'], '  reason\n'] as const;
  assert.deepEqual(requests.answer.parse(response), response);
});

test('sent image requests reject invalid keys, session IDs and extra paths', () => {
  const valid = 'a'.repeat(24) + '1';
  for (const key of ['../1.png', 'file:///tmp/1.png', 'a'.repeat(24) + '9', 'a'.repeat(24) + '\n']) {
    assert.throws(() => requests.sentImage.parse([sessionId, key]), /Invalid sent image key/);
  }
  assert.throws(() => requests.sentImage.parse(['../sessions', valid]), /Invalid session ID/);
  assert.throws(() => requests.sentImage.parse([sessionId, valid, '/tmp/profile']), /expects 2 arguments/);
});

const instance = 'user:counter:00000000-0000-4000-8000-000000000001';
const definition = { id: 'counter', title: 'Counter', source: '  fn init(p, s) { 0 }\n', sessionRead: false };
const tileRevision = 'a'.repeat(64);

test('a user tile instance survives storage and can use the existing one-time popup policy', () => {
  const withTile = {
    ...layout,
    root: { ...layout.root, tabs: ['chat', instance], active: instance },
  };
  assert.deepEqual(requests.saveLayout.parse([withTile]), [withTile]);
  assert.deepEqual(parseStoredLayout(Buffer.from(JSON.stringify(withTile))), withTile);
  const [tile] = bridgeRequests.authorizeTileWindow.parse([instance]);
  const policy = tileWindowPolicy();
  const frameName = policy.authorize(tile, 'nonce', 0);
  assert.equal(policy.take({ ...blankPopup, frameName }, 1), instance);
  assert.equal(policy.take({ ...blankPopup, frameName }, 2), null);
});

test('rejects filesystem-like, builtin, and ambiguous user tile instance IDs', () => {
  for (const id of [
    null, 'chat', instance.replace('counter', '../counter'), instance.replace('counter', 'COM1'),
    instance.replace('counter', 'com1'), instance.replace('counter', 'a'.repeat(65)),
    `${instance}\n`, instance.replace('4000', 'ABCD'), 'user:counter:1', instance.replace('counter', 'other:counter'),
  ]) {
    assert.throws(() => requests.runUserTile.parse([id, null, null, tileRevision]), /Invalid user tile instance/);
    if (id !== 'chat') assert.throws(() => bridgeRequests.authorizeTileWindow.parse([id]), /Invalid desktop tile/);
  }
  assert.throws(() => requests.runUserTile.parse([instance, '../other', null, tileRevision]), /Invalid session ID/);
  assert.throws(() => requests.runUserTile.parse([instance, null, null, '42']), /Invalid user tile revision/);
  assert.deepEqual(requests.runUserTile.parse([instance, null, null, tileRevision]), [instance, null, null, tileRevision]);
});

test('save cannot include grants or paths; grant accepts only a definition ID and explicit boolean', () => {
  const requested = { ...definition, sessionRead: true };
  assert.deepEqual(requests.saveUserTile.parse([requested]), [requested]);
  assert.deepEqual(requests.grantUserTile.parse([definition.id, true]), [definition.id, true]);
  assert.deepEqual(requests.grantUserTile.parse([definition.id, false]), [definition.id, false]);
  for (const extra of [{ granted: true }, { capabilities: ['shell'] }, { reviewed: {} }, { path: '../profile' }]) {
    assert.throws(() => requests.saveUserTile.parse([{ ...requested, ...extra }]), /Invalid user tile definition/);
  }
  assert.throws(() => requests.grantUserTile.parse([instance, true]), /definition ID/);
  assert.throws(() => requests.grantUserTile.parse([definition.id, 'true']), /permission/);
});

test('checks source and title UTF-8 bounds without rewriting source', () => {
  const source = '💬'.repeat(16_384);
  const title = 'é'.repeat(64);
  assert.deepEqual(requests.saveUserTile.parse([{ ...definition, source, title }]), [{ ...definition, source, title }]);
  for (const fields of [{ source: `${source}x` }, { title: `${title}x` }, { title: ' ' }, { source: ' \n' }]) {
    assert.throws(() => requests.saveUserTile.parse([{ ...definition, ...fields }]), /Invalid user tile definition/);
  }
});

test('only accepts bounded v1 control events, never host-generated session or effect events', () => {
  const valid = { kind: 'sort', id: 'items', value: { column: 'status', desc: true } };
  assert.deepEqual(requests.runUserTile.parse([instance, sessionId, valid, tileRevision]), [instance, sessionId, valid, tileRevision]);
  for (const event of [
    { kind: 'session', id: 'session', value: { session: sessionId } },
    { kind: 'effect_result', id: 'read', value: null },
    { kind: 'press', id: 'increment', value: true },
    { kind: 'press', id: 'increment', value: null, sessionRead: true },
    { kind: 'change', id: 'draft', value: Infinity },
    { kind: 'change', id: 'draft', value: '💬'.repeat(4_096) },
    { kind: 'change', id: 'draft', value: '\t'.repeat(9_000) },
    { kind: 'expand', id: 'tree', value: { id: 'row', open: true, extra: true } },
  ]) {
    assert.throws(() => requests.runUserTile.parse([instance, sessionId, event, tileRevision]), /Invalid user tile event/);
  }
});

test('does not expose the host review binding or undeclared native definition fields', () => {
  const publicDefinition = { ...definition, multiple: true, granted: false, revision: tileRevision };
  const review = { ...publicDefinition, grant_revision: 'b'.repeat(64) };
  assert.deepEqual(parseUserTileReview(JSON.stringify(review)), publicDefinition);
  const catalog = {revision: '1', definitions: [publicDefinition], unavailable: [], notices: []};
  assert.deepEqual(parseUserTiles(JSON.stringify({...catalog, definitions: [review]})), catalog);
  assert.throws(() => parseUserTiles(JSON.stringify({...catalog, definitions: new Array(65).fill(publicDefinition)})),
    /Invalid native user tile catalog/);
  assert.throws(() => parseUserTiles(JSON.stringify({...catalog, notices: ['a'.repeat(1025)]})),
    /Invalid native user tile catalog/);
});

test('carries a missing script location separately without exposing executable tile fields', () => {
  const publicDefinition = { ...definition, multiple: true, granted: false, revision: tileRevision };
  const missing = {id: 'ferry-reader', title: 'Ferry reader', scriptPath: 'scripts/tools/lecteur été.RHAI'};
  const catalog = {revision: '2', definitions: [publicDefinition], unavailable: [missing], notices: []};
  assert.deepEqual(parseUserTiles(JSON.stringify(catalog)), catalog);
  assert.throws(() => parseUserTiles(JSON.stringify({...catalog, unavailable: [{...missing, granted: true}]})),
    /Invalid unavailable user tile/);
  assert.throws(() => parseUserTiles(JSON.stringify({...catalog, unavailable: new Array(64).fill(missing)})),
    /Invalid native user tile catalog/);
  for (const scriptPath of [
    '/profile/scripts/reader.rhai', 'C:/profile/scripts/reader.rhai', 'scripts\\reader.rhai',
    'scripts/../reader.rhai', 'scripts/./reader.rhai', 'scripts//reader.rhai', 'scripts/C:/reader.rhai',
  ]) {
    assert.throws(() => parseUserTiles(JSON.stringify({...catalog, unavailable: [{...missing, scriptPath}]})),
      /Invalid unavailable user tile/);
  }
});

test('preview accepts only bounded source and a capability declaration, never session access', () => {
  assert.deepEqual(requests.userTilePreview.parse([definition.source, true]), [definition.source, true]);
  for (const args of [
    [' ', true], ['💬'.repeat(16_385), true], [definition.source, {session: sessionId, granted: true}],
  ]) {
    assert.throws(() => requests.userTilePreview.parse(args), /Invalid user tile preview/);
  }
  assert.throws(() => requests.userTiles.parse(['/tmp/tile-store']), /Invalid user tile catalog revision/);
});

test('rejects malformed or unbounded tile views before forwarding them', () => {
  const node = { type: 'text', props: { text: '1' } };
  const view = { type: 'column', children: [node] };
  assert.deepEqual(parseTileNode(JSON.stringify(view)), view);
  for (const invalid of [
    { ...node, props: [] },
    { ...node, id: 4 },
    { ...node, children: { type: 'text' } },
    { ...node, hidden: true },
    { ...node, props: { text: 'x'.repeat(1_048_576) } },
    { ...view, children: new Array(2_000).fill(node) },
  ]) {
    assert.throws(() => parseTileNode(JSON.stringify(invalid)), /Invalid user tile view/);
  }
});

test('detached gesture requests carry only an allowlisted tile action', () => {
  assert.deepEqual(bridgeRequests.detachedGesture.parse(['surfacesOpenFile']), ['surfacesOpenFile']);
  assert.deepEqual(bridgeRequests.detachedGesture.parse(['peersAnswerRemoteDecision']), ['peersAnswerRemoteDecision']);
  for (const action of ['terminalStart', 'deleteSession', 'authorizeTileWindow', 'surfaceOpenFile', '', null, 1]) {
    assert.throws(() => bridgeRequests.detachedGesture.parse([action]), /Invalid detached gesture action/);
  }
  assert.throws(() => bridgeRequests.detachedGesture.parse(['surfacesOpenFile', 'extra']), /expects 1 arguments/);
});

test('notes close IPC accepts only correlated decisions and explicit readiness', () => {
  assert.deepEqual(requests.answerNotesClose.parse([1, 'cancel']), [1, 'cancel']);
  assert.deepEqual(bridgeRequests.notesCloseReady.parse([false]), [false]);
  for (const id of [null, '1', 0, -1, 1.5, NaN, Infinity, Number.MAX_SAFE_INTEGER + 1]) {
    assert.throws(() => requests.answerNotesClose.parse([id, 'allow']), /Invalid notes close answer/);
  }
  assert.throws(() => requests.answerNotesClose.parse([1, 'save']), /Invalid notes close answer/);
  assert.throws(() => bridgeRequests.notesCloseReady.parse([1]), /Invalid notes close readiness/);
});
