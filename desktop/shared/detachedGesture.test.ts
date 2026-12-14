import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  allowsDetachedGesture, createDetachedGestureGrants, DETACHED_GESTURE_ACTIONS, DETACHED_GESTURE_MS,
} from './detachedGesture';

function clock() {
  let at = 1_000;
  return {
    now: () => at,
    advance(ms: number) {
      at += ms;
    },
  };
}

test('a detached tile gesture needs native input and only authorizes that tile action once', () => {
  const time = clock();
  const grants = createDetachedGestureGrants(time.now);
  grants.register(7, 'surfaces');

  assert.equal(grants.authorize(7, 'surfacesOpenFile'), false, 'no native input yet');
  assert.equal(grants.authorize(null, 'surfacesOpenFile'), false, 'no focused popup');

  grants.nativeInput(7);
  // An action from another tile is refused and does not spend this gesture.
  assert.equal(grants.authorize(7, 'peersCopyKey'), false);
  assert.equal(grants.authorize(8, 'surfacesOpenFile'), false);
  assert.equal(grants.authorize(7, 'surfacesOpenLink'), true);
  // Single use: the same input cannot authorize a second call.
  assert.equal(grants.authorize(7, 'surfacesOpenFile'), false);
});

test('detached tile gestures expire quickly and are discarded on blur or close', () => {
  const time = clock();
  const grants = createDetachedGestureGrants(time.now);
  grants.register(1, 'peers');
  grants.register(2, 'profiles');

  grants.nativeInput(1);
  time.advance(DETACHED_GESTURE_MS);
  assert.equal(grants.authorize(1, 'peersCopyKey'), false, 'expired');

  grants.nativeInput(2);
  time.advance(DETACHED_GESTURE_MS - 1);
  assert.equal(grants.authorize(2, 'profilesExport'), true);

  grants.nativeInput(1);
  grants.blur(1);
  assert.equal(grants.authorize(1, 'peersCopyKey'), false, 'blurred');

  grants.register(3, 'profiles');
  grants.nativeInput(3);
  grants.release(3);
  assert.equal(grants.authorize(3, 'profilesExport'), false, 'closed');
});

test('native input in one popup cannot authorize another popup', () => {
  const time = clock();
  const grants = createDetachedGestureGrants(time.now);
  grants.register(1, 'surfaces');
  grants.register(2, 'peers');

  grants.nativeInput(2);
  assert.equal(grants.authorize(1, 'surfacesOpenFile'), false);
  assert.equal(grants.authorize(2, 'peersRenewGrant'), true);
});

test('each detached tile owns only its narrowed gesture actions', () => {
  assert.equal(allowsDetachedGesture('tools', 'toolsSaveLimits'), true);
  assert.equal(allowsDetachedGesture('sandbox', 'toolsPluginRun'), false);
  assert.equal(allowsDetachedGesture('sandbox', 'sandboxSave'), true);
  assert.equal(allowsDetachedGesture('sandbox', 'sandboxRunApply'), true);
  assert.equal(allowsDetachedGesture('tools', 'sandboxRunApply'), true);
  assert.equal(allowsDetachedGesture('surfaces', 'sandboxRunApply'), false);
  assert.equal(allowsDetachedGesture('terminal', 'toolsAddServer'), false);
  for (const tile of ['chat', 'decisions', 'jam', 'jam.graph', 'jam.board']) {
    assert.equal(allowsDetachedGesture(tile, 'jamReview'), true);
    assert.equal(allowsDetachedGesture(tile, 'jamLibrary'), tile.startsWith('jam'));
  }
  assert.equal(allowsDetachedGesture('surfaces', 'surfacesOpenLink'), true);
  assert.equal(allowsDetachedGesture('surfaces', 'surfacesFrame'), false);
  assert.equal(allowsDetachedGesture('surfaces', 'surfacesOpenSessionFile'), true);
  assert.equal(allowsDetachedGesture('chat', 'surfacesOpenSessionFile'), true);
  for (const action of ['surfacesOpenUrl', 'surfacesOpenFile', 'surfacesOpenAvailable', 'surfacesConnect', 'surfacesClose', 'surfacesPreview']) {
    assert.equal(allowsDetachedGesture('chat', action), false, action);
  }
  assert.equal(allowsDetachedGesture('terminal', 'surfacesOpenSessionFile'), false);
  for (const tile of ['peers', 'screen.peers']) {
    assert.equal(allowsDetachedGesture(tile, 'peersRenewGrant'), true);
    assert.equal(allowsDetachedGesture(tile, 'peersAnswerRemoteDecision'), true);
    assert.equal(allowsDetachedGesture(tile, 'remoteShellOpen'), false);
  }
  assert.equal(allowsDetachedGesture('remote-shell', 'remoteShellOpen'), true);
  assert.equal(allowsDetachedGesture('remote-shell', 'peersCopyKey'), false);
  for (const action of ['processManagerRustTrust', 'processManagerRustRevoke']) {
    assert.equal(allowsDetachedGesture('process-manager', action), true);
    assert.equal(allowsDetachedGesture('chat', action), false);
  }
  assert.equal(allowsDetachedGesture('process-manager', 'processManagerConfirmStop'), false);
  assert.equal(allowsDetachedGesture('profiles', 'profilesDelete'), true);
  assert.equal(allowsDetachedGesture('profiles', 'profilesSwitch'), false);
  assert.equal(allowsDetachedGesture('terminal', 'surfacesOpenFile'), false);
  for (const action of ['terminalStart', 'deleteSession', 'authorizeTileWindow', 'surfacesFrame', 'profilesCreate']) {
    assert.equal(DETACHED_GESTURE_ACTIONS.has(action), false);
  }
});

test('tiles that show profile buttons may borrow a gesture only to prepare a run', () => {
  for (const tile of ['buttons', 'chat', 'composer']) {
    assert.equal(allowsDetachedGesture(tile, 'profilesPrepareButton'), true, tile);
    assert.equal(allowsDetachedGesture(tile, 'profilesRunButtonShell'), false, tile);
    assert.equal(allowsDetachedGesture(tile, 'profilesFinishButton'), false, tile);
  }
  assert.equal(allowsDetachedGesture('profiles', 'profilesPrepareButton'), false);
  assert.equal(allowsDetachedGesture('terminal', 'profilesPrepareButton'), false);
});
