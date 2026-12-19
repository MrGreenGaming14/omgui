import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createOmguiBridge} from '../../../app/composition/bridge';
import {allowsDetachedGesture} from '../../../app/composition/detachedGestures';
import {tilePlacementKey, parseStoredTileKey} from '../../../app/composition/tilePlacement';
import {isLatestNotice} from '../../transcript/shared/api';
import {jamNoticeLabel} from './api';
import {resolveTileId} from '../../tiling/shared/api';
import {extensionRegistry} from '../../extensions/shared/api';
import {parseStoredLayout} from '../../../app/composition/ipc';

test('Jam rejects renderer-supplied paths before privileged IPC', async () => {
  const api = createOmguiBridge({
    invoke: async () => assert.fail('Invalid Jam request reached the host'),
    sendSync: () => assert.fail('Unexpected synchronous IPC'),
  }, () => false);
  await assert.rejects(api.jamSnapshot('local-session', '/tmp/other-profile', null, 0), /Invalid Jam revision/);
  await assert.rejects(api.jamSnapshot('local-session', 'root:12', null, 0), /Invalid Jam revision/);
  await assert.rejects(api.jamSnapshot('../other-session', null, null, 0), /Invalid session ID/);
  await assert.rejects(api.jamSnapshot('local-session', null, '../other-run', 0), /Invalid session ID/);
  for (const wait of [NaN, Infinity, -1, 0.5, 30_001, '25000']) {
    await assert.rejects(Reflect.apply(api.jamSnapshot, undefined, ['local-session', null, null, wait]), /Invalid Jam wait/);
  }
  await assert.rejects(api.jamAction('../other-session', {kind: 'resume', run: 'r1'}), /Invalid session ID/);
  await assert.rejects(Reflect.apply(api.jamAction, undefined, ['s', {kind: 'run', command: 'echo test'}]), /Unknown Jam action/);
  await assert.rejects(Reflect.apply(api.jamAction, undefined, ['s', {kind: 'read', ids: ['p4', null]}]), /Invalid Jam text/);
  const resolve = {kind: 'resolve', run: 'r1', incident: 1, action: 'skip'};
  await assert.rejects(Reflect.apply(api.jamAction, undefined, ['s', {...resolve, run: '../other-run'}]), /Invalid session ID/);
  for (const incident of [0, 1.5, 1_000_001, '1']) {
    await assert.rejects(Reflect.apply(api.jamAction, undefined, ['s', {...resolve, incident}]), /Invalid Jam incident ID/);
  }
  await assert.rejects(Reflect.apply(api.jamAction, undefined, ['s', {...resolve, action: 'cancel'}]), /Invalid Jam incident resolution/);
  for (const outcome of ['a'.repeat(257), 'a\0', null]) {
    await assert.rejects(Reflect.apply(api.jamAction, undefined, ['s', {...resolve, outcome}]), /Invalid Jam text/);
  }
});

test('Jam saves, runs and reviews require user input and reject invalid targets', async () => {
  const api = createOmguiBridge({
    invoke: async () => assert.fail('Unsafe request reached the host'),
    sendSync: () => assert.fail('Unexpected synchronous IPC'),
  }, () => false);
  const review = {kind: 'review', run: 'r1', path: 'gate', token: '0123456789abcdef', allow: true} as const;
  await assert.rejects(api.jamAction('s', review), /user gesture/);
  await assert.rejects(api.jamAction('s', {...review, allow: false}), /user gesture/);
  await assert.rejects(api.jamAction('s', {...review, token: ''}), /Invalid Jam program review/);
  await assert.rejects(Reflect.apply(api.jamAction, null, ['s', {...review, allow: 'no'}]), /Invalid Jam program review/);
  await assert.rejects(api.jamLibrary('s', {kind: 'run', name: 'check', source: ''}), /user gesture/);
  await assert.rejects(api.jamLibrary('s', {kind: 'save', name: 'copy', from: 'check', source: ''}), /user gesture/);
  for (const name of ['../escape', 'C:\\\\test', '/other', '..']) {
    await assert.rejects(api.jamLibrary('s', {kind: 'open', name}), /Invalid saved Jam name/);
  }
});

test('Jam accepts empty and board/run revisions for live snapshots', async () => {
  const api = createOmguiBridge({
    invoke: async () => null,
    sendSync: () => assert.fail('Unexpected synchronous IPC'),
  }, () => false);
  assert.equal(await api.jamSnapshot('local-session', '', null, 0), null);
  assert.equal(await api.jamSnapshot('local-session', 'root:12:18446744073709551615', 'run-1', 30_000), null);
});

test('a detached review gesture does not allow a library mutation', async () => {
  const calls: string[] = [];
  const api = createOmguiBridge({
    invoke: async channel => { calls.push(channel); },
    sendSync: () => assert.fail('Unexpected synchronous IPC'),
  }, () => false, action => allowsDetachedGesture('decisions', action));
  await api.jamAction('s', {kind: 'review', run: 'r1', path: 'gate', token: '0123456789abcdef', allow: false});
  await assert.rejects(api.jamLibrary('s', {kind: 'run', name: 'check', source: ''}), /user gesture/);
  assert.deepEqual(calls, ['omgui:jamAction']);
});

test('disabled extensions round-trip existing saved layouts but cannot authorize detached actions', t => {
  extensionRegistry.setEnabled('jam', false);
  t.after(() => extensionRegistry.setEnabled('jam', true));
  const layout = {root: {type: 'pane', id: 'main', tabs: ['jam', 'jam.board', 'jam.graph'], active: 'jam.board'},
    focus: 'main', maximized: null, locked: false};
  const saved = new TextEncoder().encode(JSON.stringify(layout));
  assert.deepEqual(parseStoredLayout(saved)?.root, layout.root);
  assert.equal(parseStoredTileKey('tile:jam.board'), 'tile:jam.board');
  assert.equal(allowsDetachedGesture('jam', 'jamReview'), false);
});

test('Jam tiles retain placement keys and narrowly scoped detached actions', () => {
  const board = resolveTileId('jam.board');
  assert.ok(board);
  assert.equal(tilePlacementKey(board), 'tile:jam.board');
  assert.equal(parseStoredTileKey('tile:jam.board'), 'tile:jam.board');
  for (const tile of ['chat', 'decisions', 'jam', 'jam.graph', 'jam.board']) {
    assert.equal(allowsDetachedGesture(tile, 'jamReview'), true);
    assert.equal(allowsDetachedGesture(tile, 'jamLibrary'), tile.startsWith('jam'));
  }
});

test('Jam notices fold like IRC and summarize their pings', () => {
  const pings = 'Jam board pings:\n- #main p1 @a mentioned you: One\n- #main p2/r3 @b replied: Two';
  const messages = [{id: 'ping', role: 'jam', text: pings}];
  assert.equal(isLatestNotice(messages, 0), true);
  messages.push({id: 'reply', role: 'assistant', text: 'On it'});
  assert.equal(isLatestNotice(messages, 0), false);
  assert.equal(jamNoticeLabel(pings), 'Jam board · 2 pings');
  assert.equal(jamNoticeLabel('Jam board pings:\n- #main p1 @a mentioned you: One'), 'Jam board · 1 ping');
  assert.equal(jamNoticeLabel('Jam incident run#4: chat worker exited'), 'Jam incident');
  assert.equal(jamNoticeLabel('Node review finished'), 'Jam notice');
});
