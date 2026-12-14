import assert from 'node:assert/strict';
import {test} from 'node:test';
import {
  CHOSEN_FOLDER, isPeerKeyShape, parseFolderFileText, parseFolderPath, parseGrantRequest, parsePeersFork,
  parsePeersScan, parsePeersSnapshot, parsePeerKey, peersRequests, PERMISSIONS, type PeersSnapshot,
} from './peers';

const key = 'a'.repeat(64);
const other = 'b'.repeat(64);

function snapshot(): Record<string, unknown> {
  return {
    now: 1_700_000_000_000,
    node: {
      running: true, startError: null, notice: null, key, name: 'this node', appVersion: '1.2.3',
      keySource: 'OS keychain', endpoint: {text: 'UDP 1 · TCP 2', tone: 'ok'}, lan: {text: 'on', tone: 'ok'}, listening: true,
    },
    tailscale: {
      mode: 'off', hostname: '', sshRouting: false, applying: false, notice: null, systemDetected: false, ready: false,
      builtin: {state: 'stopped', text: 'Stopped', tone: 'faint', hasAuthUrl: false},
      system: {text: 'off: not detected', tone: 'faint'}, systemOff: true,
    },
    peers: [{
      key: other, name: 'peer', source: 'LAN (mDNS)', online: true, lastSeenMs: 1_699_999_000_000, lastSeen: 'now',
      appVersion: '1.3.0', relation: 'behind', transport: 'direct (QUIC)', protocol: 'Shared protocol available', hasAddress: true,
    }],
    nearby: [{key: 'c'.repeat(64), name: 'nearby', source: 'Tailscale', seenMs: 1_699_999_500_000, lastSeen: 'now', appVersion: '1.2.0', relation: 'current'}],
    remoteSessions: [{peer: other, peerName: 'peer', id: 'session-1', title: 'A session', harness: 'omp', access: 'view, drive', canDrive: true, canFork: true, online: true}],
    sharedFolders: [{peer: other, peerName: 'peer', path: '/srv/share', canWrite: true, online: true}],
    grants: [{id: 'g1', peer: other, peerName: 'peer', direction: 'given', summary: 'Share, drive · no end date', reshare: false, ended: false}],
    resources: [{key: '{"Prompt":{"session":"session-1","turn":1}}', label: 'A session prompt', permissions: ['suggest', 'drive', 'fork'], initial: 'fork', prompt: true, ssh: false}],
    screen: {kind: 'panel'},
  };
}

test('parses a peer snapshot and each screen shape', () => {
  const parsed = parsePeersSnapshot(JSON.stringify(snapshot()));
  assert.equal(parsed.node.running, true);
  assert.equal(parsed.peers[0]?.transport, 'direct (QUIC)');
  assert.deepEqual(parsed.peers[0]?.lastSeenMs, 1_699_999_000_000);
  assert.equal(parsed.remoteSessions[0]?.canDrive, true);
  assert.equal(parsed.resources[0]?.initial, 'fork');
  assert.deepEqual(parsed.screen, {kind: 'panel'});

  const folder = parsePeersSnapshot(JSON.stringify({
    ...snapshot(),
    screen: {
      kind: 'folder', id: '1', peer: other, peerName: 'peer', folder: '/srv/share', canWrite: true, path: 'docs',
      entries: [{name: 'notes.md', dir: false, size: 12}, {name: 'images', dir: true, size: 0}],
      file: {path: 'docs/notes.md', size: 12, binary: false},
    },
  }));
  assert.equal(folder.screen.kind, 'folder');
  assert.equal(folder.screen.kind === 'folder' ? folder.screen.entries[1]?.dir : undefined, true);
  assert.equal(folder.screen.kind === 'folder' ? folder.screen.id : undefined, '1');

  const remote = parsePeersSnapshot(JSON.stringify({
    ...snapshot(),
    screen: {kind: 'remote', id: '2', peer: other, peerName: 'peer', session: 'session-1', title: 'A session', canDrive: false, canFork: true, notice: 'View only'},
  }));
  assert.equal(remote.screen.kind, 'remote');
  assert.equal(remote.screen.kind === 'remote' ? remote.screen.notice : undefined, 'View only');
  assert.equal(remote.screen.kind === 'remote' ? remote.screen.id : undefined, '2');
});

test('rejects malformed peer snapshots instead of passing them to the renderer', () => {
  const missingKey = snapshot();
  delete (missingKey.node as Record<string, unknown>).key;
  assert.throws(() => parsePeersSnapshot(JSON.stringify(missingKey)), /Invalid node key/);

  assert.throws(() => parsePeersSnapshot(JSON.stringify({...snapshot(), screen: {kind: 'browser'}})), /Invalid Peers screen/);
  assert.throws(() => parsePeersSnapshot(JSON.stringify({
    ...snapshot(),
    screen: {kind: 'folder', id: '0', peer: other, peerName: 'peer', folder: '/srv/share', canWrite: true, path: '', entries: [], file: null},
  })), /Invalid folder screen/);
  assert.throws(() => parsePeersSnapshot(JSON.stringify({...snapshot(), peers: {}})), /Invalid peers/);
  assert.throws(() => parsePeersSnapshot(JSON.stringify({...snapshot(), tailscale: {...(snapshot().tailscale as object), mode: 'custom'}})),
    /Invalid Tailscale mode/);
  const badRelation = snapshot();
  (badRelation.peers as Record<string, unknown>[])[0]!.relation = 'older';
  assert.throws(() => parsePeersSnapshot(JSON.stringify(badRelation)), /Invalid peer version/);
});

test('parses the scan and fork wrappers', () => {
  const scan = parsePeersScan(JSON.stringify({found: 2, snapshot: snapshot()}));
  assert.equal(scan.found, 2);
  assert.equal(scan.snapshot.peers.length, 1);

  const fork = parsePeersFork(JSON.stringify({sessionId: 'fork-1', snapshot: snapshot()}));
  assert.equal(fork.sessionId, 'fork-1');
  assert.equal(fork.snapshot.node.running, true);
  assert.throws(() => parsePeersScan(JSON.stringify({found: -1, snapshot: snapshot()})), /Invalid Tailscale scan/);
});

test('accepts hex and base32 peer keys and trims whitespace', () => {
  assert.equal(isPeerKeyShape(key), true);
  assert.equal(isPeerKeyShape(`ed25519/${key.toUpperCase()}`), true);
  assert.equal(isPeerKeyShape('A'.repeat(52)), true);
  assert.equal(isPeerKeyShape('not a key'), false);
  assert.equal(parsePeerKey(` ${key} `), key);
  assert.throws(() => parsePeerKey('not a key'), /Invalid public key/);
});

test('folder paths stay inside the share', () => {
  assert.equal(parseFolderPath(''), '');
  assert.equal(parseFolderPath('docs/notes.md'), 'docs/notes.md');
  for (const bad of ['/etc/passwd', 'docs/../secret', 'docs//notes.md', './notes.md', 'docs\\notes.md']) {
    assert.throws(() => parseFolderPath(bad), /Invalid folder path/, bad);
  }
  assert.throws(() => parseFolderPath('', {file: true}), /Invalid folder path/);
  assert.throws(() => peersRequests.peersListFolder.parse(['1', '../secret']), /Invalid folder path/);
  assert.equal(parseFolderFileText(null), null);
  assert.equal(parseFolderFileText('text'), 'text');
  assert.throws(() => parseFolderFileText(1), /Invalid file text/);
});

test('grant requests carry every field and check their bounds', () => {
  const grant = parseGrantRequest({
    peer: other, resource: CHOSEN_FOLDER, permission: 'view', ttlHours: 24, reshare: false, futureSessions: false, sshConfirmed: false,
  });
  assert.deepEqual(grant, {
    peer: other, resource: CHOSEN_FOLDER, permission: 'view', ttlHours: 24, reshare: false, futureSessions: false, sshConfirmed: false,
  });
  assert.throws(() => parseGrantRequest({
    peer: other, resource: CHOSEN_FOLDER, permission: 'view', ttlHours: 0, reshare: false, futureSessions: false, sshConfirmed: false,
  }), /between 1 and 87600 hours/);
  assert.throws(() => parseGrantRequest({
    peer: other, resource: CHOSEN_FOLDER, permission: 'admin', ttlHours: 1, reshare: false, futureSessions: false, sshConfirmed: false,
  }), /Invalid permission/);
  assert.throws(() => parseGrantRequest({
    peer: other, resource: CHOSEN_FOLDER, permission: 'view', ttlHours: 1, reshare: false, futureSessions: false, sshConfirmed: false, extra: 1,
  }), /Invalid grant/);
});

test('snapshot types stay aligned with the four permissions', () => {
  const parsed: PeersSnapshot = parsePeersSnapshot(JSON.stringify(snapshot()));
  assert.deepEqual(PERMISSIONS, ['view', 'suggest', 'drive', 'fork']);
  assert.deepEqual(parsed.resources[0]?.permissions, ['suggest', 'drive', 'fork']);
});
