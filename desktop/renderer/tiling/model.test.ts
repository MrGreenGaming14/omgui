import assert from 'node:assert/strict';
import { test } from 'node:test';
import { decodeLayout, defaultLayout, MAX_LAYOUT_TILES, parseLayout, reducer, type LayoutAction, type LayoutState, type Pane, type Split, type Tile, type Tree } from './model';

function pane(tree: Tree): Pane {
  assert.ok(tree.type === 'pane');
  return tree;
}

function split(tree: Tree): Split {
  assert.ok(tree.type === 'split');
  return tree;
}

test('same-pane drops insert before the named tab in either direction', () => {
  let state = defaultLayout();
  state = reducer(state, {type: 'open', pane: 'chat', tile: 'composer'});
  state = reducer(state, {type: 'open', pane: 'chat', tile: 'decisions'});
  const original = state;
  state = reducer(state, {type: 'move', tile: 'chat', pane: 'chat', zone: 'center', before: 'decisions'});
  assert.deepEqual(pane(split(state.root).second).tabs, ['composer', 'chat', 'decisions']);
  state = reducer(state, {type: 'move', tile: 'decisions', pane: 'chat', zone: 'center', before: 'composer'});
  assert.deepEqual(pane(split(state.root).second).tabs, ['decisions', 'composer', 'chat']);
  state = reducer(state, {type: 'move', tile: 'decisions', pane: 'chat', zone: 'center'});
  assert.deepEqual(pane(split(state.root).second).tabs, ['composer', 'chat', 'decisions']);
  state = reducer(state, {type: 'move', tile: 'chat', pane: 'chat', zone: 'center', before: 'chat'});
  assert.deepEqual(pane(split(state.root).second).tabs, ['composer', 'chat', 'decisions']);
  assert.equal(pane(split(state.root).second).active, 'chat');
  assert.deepEqual(pane(split(original.root).second).tabs, ['chat', 'composer', 'decisions']);
});

test('cross-pane drops that empty the source collapse the divider without losing the destination', () => {
  let state = reducer(defaultLayout(), {type: 'open', pane: 'chat', tile: 'composer'});
  state = reducer(state, {type: 'move', pane: 'chat', tile: 'sidebar', zone: 'center', before: 'composer'});
  assert.deepEqual(state.root, {type: 'pane', id: 'chat', tabs: ['chat', 'sidebar', 'composer'], active: 'sidebar'});
  assert.equal(state.focus, 'chat');
  state = reducer(state, {type: 'open', pane: 'chat', tile: 'composer'});
  assert.deepEqual(pane(state.root).tabs, ['chat', 'sidebar', 'composer']);
  assert.equal(pane(state.root).active, 'composer');
});

test('each edge splits only its target and places the new tile on the requested side', () => {
  const state = defaultLayout();
  for (const [zone, axis, newFirst] of [
    ['left', 'row', true], ['right', 'row', false], ['top', 'column', true], ['bottom', 'column', false],
  ] as const) {
    const action = {type: 'move', tile: 'composer', pane: 'chat', zone} as const;
    const moved = reducer(state, action);
    const root = split(moved.root);
    const nested = split(root.second);
    const composer = pane(newFirst ? nested.first : nested.second);
    const chat = pane(newFirst ? nested.second : nested.first);
    assert.equal(nested.axis, axis, zone);
    assert.equal(chat.id, 'chat', zone);
    assert.equal(composer.active, 'composer', zone);
    assert.equal(moved.focus, composer.id, zone);
    assert.equal(pane(root.first).active, 'sidebar', zone);
    assert.deepEqual(moved, reducer(state, action), zone);
  }
});

test('a saved Notes split reopens beside Chat without replacing it', () => {
  const state = reducer(defaultLayout(), {type: 'move', tile: 'notes', pane: 'chat', zone: 'right'});
  const restored = decodeLayout(JSON.parse(JSON.stringify(state)));
  const pair = split(split(restored.root).second);
  assert.equal(pane(pair.first).active, 'chat');
  assert.equal(pane(pair.second).active, 'notes');
  assert.equal(pair.axis, 'row');
});

test('edge drops never leave an empty source pane or duplicate an existing tile', () => {
  const initial = defaultLayout();
  assert.strictEqual(reducer(initial, {type: 'move', tile: 'chat', pane: 'chat', zone: 'bottom'}), initial);
  let state = reducer(initial, {type: 'open', pane: 'chat', tile: 'composer'});
  state = reducer(state, {type: 'move', tile: 'composer', pane: 'chat', zone: 'bottom'});
  const splitChat = split(split(state.root).second);
  assert.deepEqual(pane(splitChat.first).tabs, ['chat']);
  assert.deepEqual(pane(splitChat.second).tabs, ['composer']);
  state = reducer(state, {type: 'move', tile: 'sidebar', pane: 'chat', zone: 'top'});
  const root = split(state.root);
  assert.equal(root.id, splitChat.id);
  assert.deepEqual(pane(root.second), pane(splitChat.second));
  assert.deepEqual(pane(split(root.first).first).tabs, ['sidebar']);
  assert.deepEqual(pane(split(root.first).second).tabs, ['chat']);
});

test('closing a tab retains the active neighbor, and closing a pane hands focus to its sibling', () => {
  let state = defaultLayout();
  state = reducer(state, {type: 'open', pane: 'chat', tile: 'composer'});
  state = reducer(state, {type: 'open', pane: 'chat', tile: 'decisions'});
  state = reducer(state, {type: 'select', pane: 'chat', tile: 'composer'});
  const closedInactive = reducer(state, {type: 'close', tile: 'chat'});
  assert.equal(pane(split(closedInactive.root).second).active, 'composer');
  state = reducer(state, {type: 'close', tile: 'composer'});
  assert.equal(pane(split(state.root).second).active, 'decisions');
  state = reducer(state, {type: 'close', tile: 'decisions'});
  assert.equal(pane(split(state.root).second).active, 'chat');
  state = reducer(state, {type: 'maximize', pane: 'chat'});
  state = reducer(state, {type: 'close', tile: 'chat'});
  assert.equal(pane(state.root).active, 'sidebar');
  assert.equal(state.focus, 'sidebar');
  assert.equal(state.maximized, null);
  assert.strictEqual(reducer(state, {type: 'close', tile: 'sidebar'}), state);
});

test('resizing a nested divider clamps the ratio while leaving its outer divider intact', () => {
  const state = reducer(defaultLayout(), {type: 'move', tile: 'composer', pane: 'chat', zone: 'bottom'});
  const root = split(state.root);
  const nested = split(root.second);
  const small = reducer(state, {type: 'resize', split: nested.id, ratio: -0.1});
  const large = reducer(small, {type: 'resize', split: nested.id, ratio: 1.1});
  assert.equal(split(split(small.root).second).ratio, 0.05);
  assert.equal(split(split(large.root).second).ratio, 0.95);
  assert.equal(split(large.root).ratio, root.ratio);
  assert.strictEqual(reducer(large, {type: 'resize', split: nested.id, ratio: NaN}), large);
});

test('locked layouts still allow tab selection and pane focus but reject edit actions', () => {
  let state = reducer(defaultLayout(), {type: 'open', pane: 'chat', tile: 'composer'});
  state = reducer(state, {type: 'move', pane: 'chat', tile: 'decisions', zone: 'bottom'});
  const root = split(state.root);
  const decisions = pane(split(root.second).second);
  state = reducer(state, {type: 'hide', pane: decisions.id});
  state = reducer(state, {type: 'lock'});
  const edits: LayoutAction[] = [
    {type: 'move', pane: 'sidebar', tile: 'composer', zone: 'center'},
    {type: 'resize', split: root.id, ratio: 0.7},
    {type: 'open', pane: 'sidebar', tile: 'decisions'},
    {type: 'replace', pane: 'chat', tile: 'decisions'},
    {type: 'swap', pane: 'chat', target: 'sidebar'},
    {type: 'close', tile: 'composer'},
    {type: 'maximize', pane: 'chat'},
    {type: 'hide', pane: 'sidebar'},
    {type: 'restore', pane: decisions.id},
    {type: 'reset'},
  ];
  for (const action of edits) assert.strictEqual(reducer(state, action), state, action.type);
  state = reducer(state, {type: 'select', pane: 'chat', tile: 'chat'});
  assert.equal(pane(split(state.root).second).active, 'chat');
  state = reducer(state, {type: 'focus', pane: 'sidebar'});
  assert.equal(state.focus, 'sidebar');
  assert.deepEqual(reducer(reducer(state, {type: 'lock'}), {type: 'reset'}), defaultLayout());
});

test('maximize toggles without flattening splits and focusing another pane restores the grid', () => {
  const state = defaultLayout();
  const maximized = reducer(state, {type: 'maximize', pane: 'sidebar'});
  assert.equal(maximized.maximized, 'sidebar');
  const restored = reducer(maximized, {type: 'maximize', pane: 'sidebar'});
  assert.equal(restored.maximized, null);
  assert.deepEqual(restored.root, state.root);
  const focused = reducer(maximized, {type: 'select', pane: 'chat', tile: 'chat'});
  assert.equal(focused.maximized, null);
  assert.equal(focused.focus, 'chat');
});

test('hiding and restoring a stack round-trips its order, active tile and original placement', () => {
  let state = reducer(defaultLayout(), {type: 'open', pane: 'sidebar', tile: 'composer'});
  state = reducer(state, {type: 'move', pane: 'chat', tile: 'decisions', zone: 'bottom'});
  state = reducer(state, {type: 'resize', split: state.root.id, ratio: 0.37});
  state = reducer(state, {type: 'maximize', pane: 'sidebar'});
  const hidden = reducer(state, {type: 'hide', pane: 'sidebar'});
  assert.deepEqual(hidden.root, split(state.root).second);
  assert.equal(hidden.maximized, null);
  assert.equal(hidden.focus, 'chat');
  const fromDisk = parseLayout(JSON.parse(JSON.stringify(hidden)));
  assert.ok(fromDisk);
  const restored = reducer(fromDisk, {type: 'restore', pane: 'sidebar'});
  assert.deepEqual(restored.root, state.root);
  assert.equal(restored.focus, 'sidebar');
  assert.deepEqual(restored.hidden, []);
  const revealed = reducer(fromDisk, {type: 'open', pane: 'chat', tile: 'sidebar'});
  assert.deepEqual(pane(split(revealed.root).first).tabs, ['sidebar', 'composer']);
  assert.equal(pane(split(revealed.root).first).active, 'sidebar');
});

test('restoring beside a missing sibling uses current focus, not a new pane with a recycled ID', () => {
  let state = reducer(defaultLayout(), {type: 'move', pane: 'chat', tile: 'composer', zone: 'top'});
  const formerSibling = pane(split(split(state.root).second).first).id;
  state = reducer(state, {type: 'hide', pane: 'chat'});
  state = reducer(state, {type: 'close', tile: 'composer'});
  assert.strictEqual(reducer(state, {type: 'hide', pane: 'sidebar'}), state);
  state = reducer(state, {type: 'move', pane: 'sidebar', tile: 'decisions', zone: 'right'});
  assert.notEqual(pane(split(state.root).second).id, formerSibling);
  state = reducer(state, {type: 'focus', pane: 'sidebar'});
  const restored = reducer(state, {type: 'restore', pane: 'chat'});
  const root = split(restored.root);
  const restoredBranch = split(root.first);
  assert.equal(restoredBranch.axis, 'column');
  assert.equal(pane(restoredBranch.first).active, 'sidebar');
  assert.equal(pane(restoredBranch.second).active, 'chat');
  assert.equal(pane(root.second).active, 'decisions');
});

test('swap moves stacks without changing their divider; replace affects only the active slot', () => {
  let state = reducer(defaultLayout(), {type: 'open', pane: 'sidebar', tile: 'composer'});
  const root = split(state.root);
  state = reducer(state, {type: 'swap', pane: 'sidebar', target: 'chat'});
  assert.deepEqual(state.root, {...root, first: root.second, second: root.first});
  assert.strictEqual(reducer(state, {type: 'replace', pane: 'sidebar', tile: 'chat'}), state);
  state = reducer(state, {type: 'replace', pane: 'sidebar', tile: 'decisions'});
  assert.deepEqual(split(state.root).second, {type: 'pane', id: 'sidebar', tabs: ['sidebar', 'decisions'], active: 'decisions'});
});

test('placing a hidden tab in another pane keeps the remaining hidden tabs restorable', () => {
  let state = reducer(defaultLayout(), {type: 'open', pane: 'sidebar', tile: 'composer'});
  state = reducer(state, {type: 'hide', pane: 'sidebar'});
  state = reducer(state, {type: 'replace', pane: 'chat', tile: 'composer'});
  assert.deepEqual(pane(state.root).tabs, ['composer']);
  state = reducer(state, {type: 'restore', pane: 'sidebar'});
  assert.deepEqual(split(state.root).first, {type: 'pane', id: 'sidebar', tabs: ['sidebar'], active: 'sidebar'});
  assert.equal(pane(split(state.root).second).active, 'composer');
});

test('a previously saved hidden stack without placement can be restored beside the focused pane', () => {
  const state = defaultLayout();
  const hidden = pane(split(state.root).first);
  const root = pane(split(state.root).second);
  const previous = parseLayout({...state, root, hidden: [hidden]});
  assert.ok(previous);
  const restored = reducer(previous, {type: 'restore', pane: hidden.id});
  assert.deepEqual(split(restored.root).first, root);
  assert.deepEqual(split(restored.root).second, hidden);
});

test('persistence rejects structurally invalid layouts instead of writing the default', () => {
  const state = defaultLayout();
  const root = split(state.root);
  const extra = {type: 'pane', id: 'extra', active: 'composer', tabs: ['composer']};
  const cases: [string, unknown][] = [
    ['missing pane focus', {...state, focus: 'missing'}],
    ['split as maximized pane', {...state, maximized: root.id}],
    ['empty pane', {...state, root: {...root, first: {...root.first, tabs: []}}}],
    ['unknown tile', {...state, root: {...root, second: {...root.second, tabs: ['mail'], active: 'mail'}}}],
    ['active tab absent from pane', {...state, root: {...root, first: {...root.first, active: 'decisions'}}}],
    ['duplicate tab in one pane', {...state, root: {...root, second: {...root.second, tabs: ['chat', 'chat']}}}],
    ['duplicate tile across panes', {...state, root: {...root, second: {...root.second, tabs: ['chat', 'sidebar']}}}],
    ['duplicate id across node kinds', {...state, root: {...root, first: {...root.first, id: root.id}}}],
    ['oversized id', {...state, root: {...root, id: 'a'.repeat(65)}}],
    ['invalid split ratio', {...state, root: {...root, ratio: 1}}],
    ['non-finite split ratio', {...state, root: {...root, ratio: Infinity}}],
    ['unknown state field', {...state, settingsPath: '/elsewhere'}],
    ['tab shared with a hidden pane', {...state, hidden: [{...extra, tabs: ['composer', 'chat']}]}],
    ['id shared with a hidden pane', {...state, hidden: [{...extra, id: 'chat'}]}],
    ['hidden placement claims a visible split id', {...state, hidden: [{...extra, placement: {split: root.id, beside: 'chat', axis: 'row', ratio: 0.5, after: true}}]}],
  ];
  for (const [reason, invalid] of cases) {
    assert.equal(parseLayout(invalid), null, reason);
    assert.deepEqual(decodeLayout(invalid), state, reason);
  }
});

const counter = (n: number): Tile => `user:counter:d76a91e2-4dd9-4852-8a1e-${String(n).padStart(12, '0')}`;

test('copies of one definition move, hide and restore by instance key without a catalog', () => {
  const first = counter(1);
  const second = counter(2);
  let state = reducer(defaultLayout(), {type: 'open', pane: 'chat', tile: first});
  state = reducer(state, {type: 'open', pane: 'chat', tile: second});
  state = reducer(state, {type: 'move', pane: 'chat', tile: first, zone: 'right'});
  const stack = pane(split(split(state.root).second).second);
  assert.deepEqual(pane(split(split(state.root).second).first).tabs, ['chat', second]);
  const hidden = reducer(state, {type: 'hide', pane: stack.id});
  const restored = decodeLayout(JSON.parse(JSON.stringify(hidden)));
  assert.deepEqual(restored.hidden?.[0].tabs, [first]);
  assert.equal(pane(split(restored.root).second).active, second);
  const reopened = reducer(restored, {type: 'restore', pane: stack.id});
  assert.deepEqual(reopened.root, state.root);
  assert.equal(parseLayout({...restored, hidden: [{...stack, tabs: [second], active: second}]}), null);
  assert.equal(parseLayout({...restored, hidden: [{...stack, tabs: ['user:../counter:bad'], active: 'user:../counter:bad'}]}), null);
});

test('valid layouts with many nested instances round-trip and cannot grow past the tab budget', () => {
  let state = defaultLayout();
  for (let i = 0; i < MAX_LAYOUT_TILES - 2; i++) {
    state = reducer(state, {type: 'move', pane: 'chat', tile: counter(i), zone: 'right'});
  }
  assert.deepEqual(parseLayout(JSON.parse(JSON.stringify(state))), state);
  const hidden = reducer(state, {type: 'hide', pane: state.focus});
  const tile = counter(MAX_LAYOUT_TILES);
  assert.equal(reducer(hidden, {type: 'open', pane: 'chat', tile}), hidden);
  assert.equal(reducer(hidden, {type: 'move', pane: 'chat', tile, zone: 'bottom'}), hidden);
  assert.deepEqual(reducer(hidden, {type: 'restore', pane: state.focus}).root, state.root);

  const oversized = {
    ...state,
    focus: 'chat',
    root: {type: 'pane', id: 'chat', active: 'chat', tabs: ['chat', ...Array.from({length: MAX_LAYOUT_TILES}, (_, i) => counter(i))]},
  };
  assert.equal(parseLayout(oversized), null);
});

test('persistence accepts four nested panes but rejects deep or cyclic untrusted input', () => {
  let valid = reducer(defaultLayout(), {type: 'move', pane: 'chat', tile: 'composer', zone: 'left'});
  valid = reducer(valid, {type: 'move', pane: 'chat', tile: 'decisions', zone: 'bottom'});
  assert.deepEqual(parseLayout(JSON.parse(JSON.stringify(valid))), valid);
  const state: LayoutState = defaultLayout();
  const leaf = split(state.root).first;
  let deep: Tree = leaf;
  for (let i = 0; i < 20_000; i++) {
    deep = {type: 'split', id: `deep-${i}`, axis: 'row', ratio: 0.5, first: deep, second: leaf};
  }
  assert.equal(parseLayout({...state, root: deep}), null);
  const cycle = {...split(state.root)};
  cycle.first = cycle;
  assert.equal(parseLayout({...state, root: cycle}), null);
});
