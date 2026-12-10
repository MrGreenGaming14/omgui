import {parseUserTileInstance, type UserTileInstance} from '../../shared/api';

export const BUILTIN_TILES = ['sidebar', 'chat', 'composer', 'decisions', 'notes', 'files', 'terminal', 'diff', 'jam', 'jam.board', 'jam.graph'] as const;
export type BuiltinTile = typeof BUILTIN_TILES[number];
export type Tile = BuiltinTile | UserTileInstance;
export type Pane = {type: 'pane'; id: string; tabs: Tile[]; active: Tile};
export type Split = {type: 'split'; id: string; axis: 'row' | 'column'; ratio: number; first: Tree; second: Tree};
export type Tree = Pane | Split;
type Placement = {split: string; beside: string; axis: Split['axis']; ratio: number; after: boolean};
type HiddenPane = Pane & {placement?: Placement};
export type LayoutState = {root: Tree; focus: string; locked: boolean; maximized: string | null; hidden?: HiddenPane[]};
export type LayoutAction =
  | {type: 'focus' | 'maximize' | 'hide' | 'restore'; pane: string}
  | {type: 'select' | 'open' | 'replace'; pane: string; tile: Tile}
  | {type: 'close'; tile: Tile}
  | {type: 'swap'; pane: string; target: string}
  | {type: 'move'; tile: Tile; pane: string; zone: 'center' | 'left' | 'right' | 'top' | 'bottom'; before?: Tile}
  | {type: 'resize'; split: string; ratio: number}
  | {type: 'lock' | 'reset'};

export const MIN_RATIO = 0.05;
export const MAX_RATIO = 0.95;
export const MAX_LAYOUT_TILES = 32;

export function defaultLayout(): LayoutState {
  return {
    root: {
      type: 'split', id: 'workspace', axis: 'row', ratio: 272 / 1280,
      first: {type: 'pane', id: 'sidebar', tabs: ['sidebar'], active: 'sidebar'},
      second: {type: 'pane', id: 'chat', tabs: ['chat'], active: 'chat'},
    },
    focus: 'chat',
    locked: false,
    maximized: null,
  };
}

function findNode(node: Tree, id: string): Tree | undefined {
  if (node.id === id) return node;
  if (node.type === 'split') return findNode(node.first, id) ?? findNode(node.second, id);
}

function findTile(node: Tree, tile: Tile): Pane | undefined {
  if (node.type === 'pane') return node.tabs.includes(tile) ? node : undefined;
  return findTile(node.first, tile) ?? findTile(node.second, tile);
}

function updateTree(node: Tree, edit: (node: Tree) => Tree): Tree {
  const replacement = edit(node);
  if (replacement !== node || node.type === 'pane') return replacement;
  const first = updateTree(node.first, edit);
  const second = updateTree(node.second, edit);
  return first === node.first && second === node.second ? node : {...node, first, second};
}

function replaceNode(node: Tree, id: string, replacement: Tree): Tree {
  return updateTree(node, item => item.id === id ? replacement : item);
}

function nextId(state: LayoutState, prefix: 'pane' | 'split'): string {
  for (let n = 1; ; n++) {
    const id = `${prefix}-${n}`;
    if (!findNode(state.root, id) && !state.hidden?.some(pane =>
      pane.id === id || pane.placement?.split === id || pane.placement?.beside === id
    )) return id;
  }
}

function focusPane(state: LayoutState, pane: string): LayoutState {
  const maximized = state.maximized === pane ? pane : null;
  return state.focus === pane && state.maximized === maximized ? state : {...state, focus: pane, maximized};
}

function selectTab(state: LayoutState, pane: Pane, tile: Tile): LayoutState {
  if (pane.active !== tile) state = {...state, root: replaceNode(state.root, pane.id, {...pane, active: tile})};
  return focusPane(state, pane.id);
}

type Cut = {root: Tree; sibling: Tree; split: Split; after: boolean};

function cutPane(node: Tree, pane: Pane): Cut | undefined {
  if (node.type === 'pane') return;
  if (node.first === pane) return {root: node.second, sibling: node.second, split: node, after: false};
  if (node.second === pane) return {root: node.first, sibling: node.first, split: node, after: true};
  const first = cutPane(node.first, pane);
  if (first) return {...first, root: {...node, first: first.root}};
  const second = cutPane(node.second, pane);
  if (second) return {...second, root: {...node, second: second.root}};
}

function adjacentPane(node: Tree, last: boolean): Pane {
  while (node.type === 'split') node = last ? node.second : node.first;
  return node;
}

function afterCut(state: LayoutState, pane: Pane, cut: Cut): LayoutState {
  return {
    ...state,
    root: cut.root,
    focus: state.focus === pane.id ? adjacentPane(cut.sibling, cut.after).id : state.focus,
    maximized: state.maximized === pane.id ? null : state.maximized,
  };
}

function withoutTab<T extends Pane>(pane: T, tile: Tile): T | null {
  if (pane.tabs.length === 1) return null;
  const index = pane.tabs.indexOf(tile);
  const tabs = pane.tabs.slice();
  tabs.splice(index, 1);
  const active = pane.active === tile ? tabs[Math.min(index, tabs.length - 1)] : pane.active;
  return {...pane, tabs, active};
}

function removeTab(state: LayoutState, pane: Pane, tile: Tile): LayoutState {
  const remaining = withoutTab(pane, tile);
  if (remaining) return {...state, root: replaceNode(state.root, pane.id, remaining)};
  const cut = cutPane(state.root, pane);
  return cut ? afterCut(state, pane, cut) : state;
}

function removeHiddenTab(state: LayoutState, tile: Tile): LayoutState {
  const {hidden} = state;
  if (!hidden) return state;
  const index = hidden.findIndex(pane => pane.tabs.includes(tile));
  if (index < 0) return state;
  const remaining = withoutTab(hidden[index], tile);
  const next = hidden.slice();
  if (remaining) next[index] = remaining;
  else next.splice(index, 1);
  return {...state, hidden: next};
}

function addToSplit(root: Tree, beside: string, pane: Pane, split: string, axis: Split['axis'], ratio: number, after: boolean): Tree {
  return updateTree(root, item => item.id !== beside ? item : {
    type: 'split', id: split, axis, ratio, first: after ? item : pane, second: after ? pane : item,
  });
}

function restorePane(state: LayoutState, pane: HiddenPane, active = pane.active): LayoutState {
  const {placement, ...stack} = pane;
  const beside = placement && findNode(state.root, placement.beside) ? placement.beside : state.focus;
  const root = addToSplit(
    state.root, beside, active === stack.active ? stack : {...stack, active},
    placement?.split ?? nextId(state, 'split'), placement?.axis ?? 'row', placement?.ratio ?? 0.5, placement?.after ?? true,
  );
  return {...state, root, focus: pane.id, maximized: null, hidden: state.hidden?.filter(item => item !== pane)};
}

function countTabs(node: Tree): number {
  return node.type === 'pane' ? node.tabs.length : countTabs(node.first) + countTabs(node.second);
}

function hasRoom(state: LayoutState): boolean {
  return countTabs(state.root) + (state.hidden?.reduce((count, pane) => count + pane.tabs.length, 0) ?? 0) < MAX_LAYOUT_TILES;
}

function moveTile(state: LayoutState, target: Pane, action: Extract<LayoutAction, {type: 'move'}>): LayoutState {
  const {tile, zone, before} = action;
  const source = findTile(state.root, tile);
  if (!source && !state.hidden?.some(pane => pane.tabs.includes(tile)) && !hasRoom(state)) return state;
  if (zone === 'center') {
    const from = source === target ? target.tabs.indexOf(tile) : -1;
    const marker = before === undefined ? -1 : target.tabs.indexOf(before);
    let index = marker < 0 ? target.tabs.length : marker;
    // The marker measures the order before we remove the dragged tab.
    if (from >= 0 && from < index) index--;
    if (from === index) return selectTab(state, target, tile);
    const tabs = target.tabs.slice();
    if (from >= 0) tabs.splice(from, 1);
    else if (source) state = removeTab(state, source, tile);
    else state = removeHiddenTab(state, tile);
    tabs.splice(index, 0, tile);
    return focusPane({...state, root: replaceNode(state.root, target.id, {...target, tabs, active: tile})}, target.id);
  }
  if (source === target && source.tabs.length === 1) return state;
  const pane: Pane = {type: 'pane', id: nextId(state, 'pane'), tabs: [tile], active: tile};
  const split = nextId(state, 'split');
  if (source) state = removeTab(state, source, tile);
  else state = removeHiddenTab(state, tile);
  const axis = zone === 'left' || zone === 'right' ? 'row' : 'column';
  const after = zone === 'right' || zone === 'bottom';
  return focusPane({...state, root: addToSplit(state.root, target.id, pane, split, axis, 0.5, after)}, pane.id);
}

export function reducer(state: LayoutState, action: LayoutAction): LayoutState {
  if (action.type === 'lock') return {...state, locked: !state.locked};
  if (state.locked && action.type !== 'select' && action.type !== 'focus') return state;
  if (action.type === 'reset') return defaultLayout();
  if (action.type === 'close') {
    const pane = findTile(state.root, action.tile);
    return pane ? removeTab(state, pane, action.tile) : removeHiddenTab(state, action.tile);
  }
  if (action.type === 'resize') {
    if (!Number.isFinite(action.ratio)) return state;
    const split = findNode(state.root, action.split);
    const ratio = Math.min(MAX_RATIO, Math.max(MIN_RATIO, action.ratio));
    if (split?.type !== 'split' || split.ratio === ratio) return state;
    return {...state, root: replaceNode(state.root, split.id, {...split, ratio})};
  }
  if (action.type === 'restore') {
    const pane = state.hidden?.find(item => item.id === action.pane);
    return pane ? restorePane(state, pane) : state;
  }
  if (!('pane' in action)) return state;
  const pane = findNode(state.root, action.pane);
  if (pane?.type !== 'pane') return state;
  switch (action.type) {
    case 'focus': return focusPane(state, pane.id);
    case 'select': return pane.tabs.includes(action.tile) ? selectTab(state, pane, action.tile) : state;
    case 'maximize': return {...state, focus: pane.id, maximized: state.maximized === pane.id ? null : pane.id};
    case 'open': {
      const existing = findTile(state.root, action.tile);
      if (existing) return selectTab(state, existing, action.tile);
      const hidden = state.hidden?.find(item => item.tabs.includes(action.tile));
      if (hidden) return restorePane(state, hidden, action.tile);
      if (!hasRoom(state)) return state;
      const root = replaceNode(state.root, pane.id, {...pane, tabs: [...pane.tabs, action.tile], active: action.tile});
      return focusPane({...state, root}, pane.id);
    }
    case 'move': return moveTile(state, pane, action);
    case 'hide': {
      const cut = cutPane(state.root, pane);
      if (!cut) return state;
      const placement = {split: cut.split.id, beside: cut.sibling.id, axis: cut.split.axis, ratio: cut.split.ratio, after: cut.after};
      return {...afterCut(state, pane, cut), hidden: [...(state.hidden ?? []), {...pane, placement}]};
    }
    case 'swap': {
      const target = findNode(state.root, action.target);
      if (target?.type !== 'pane' || target === pane) return state;
      const root = updateTree(state.root, node => node === pane ? target : node === target ? pane : node);
      return focusPane({...state, root}, pane.id);
    }
    case 'replace': {
      if (findTile(state.root, action.tile)) return state;
      state = removeHiddenTab(state, action.tile);
      const tabs = pane.tabs.map(tile => tile === pane.active ? action.tile : tile);
      const root = replaceNode(state.root, pane.id, {...pane, tabs, active: action.tile});
      return focusPane({...state, root}, pane.id);
    }
  }
  return state;
}

type RecordValue = Record<string, unknown>;
type Seen = {ids: Set<string>; tiles: Set<Tile>};

function hasKeys(value: unknown, required: string[], optional?: string): value is RecordValue {
  if (value === null || typeof value !== 'object') return false;
  const proto = Object.getPrototypeOf(value);
  return (proto === Object.prototype || proto === null) &&
    required.every(key => Object.hasOwn(value, key)) &&
    Object.keys(value).every(key => key === optional || required.includes(key));
}

function isId(id: unknown): id is string {
  return typeof id === 'string' && id.length > 0 && id.length <= 64 && !/[^A-Za-z0-9_-]/.test(id);
}

function claimId(id: unknown, seen: Seen): id is string {
  if (!isId(id) || seen.ids.has(id)) return false;
  seen.ids.add(id);
  return true;
}

export function isBuiltinTile(tile: unknown): tile is BuiltinTile {
  return BUILTIN_TILES.some(value => tile === value);
}

export function isTile(tile: unknown): tile is Tile {
  return isBuiltinTile(tile) || parseUserTileInstance(tile) !== null;
}

function isAxis(axis: unknown): axis is Split['axis'] {
  return axis === 'row' || axis === 'column';
}

function isRatio(ratio: unknown): ratio is number {
  return typeof ratio === 'number' && ratio >= MIN_RATIO && ratio <= MAX_RATIO;
}

function parsePane(value: unknown, seen: Seen, hidden = false): HiddenPane | null {
  if (!hasKeys(value, ['type', 'id', 'tabs', 'active'], hidden ? 'placement' : undefined)) return null;
  const {type, id, tabs, active, placement} = value;
  if (type !== 'pane' || !claimId(id, seen) || !Array.isArray(tabs) || !tabs.length ||
    tabs.length > MAX_LAYOUT_TILES - seen.tiles.size) return null;
  const validated: Tile[] = [];
  let selected: Tile | undefined;
  for (const tab of tabs) {
    if (!isTile(tab) || seen.tiles.has(tab)) return null;
    validated.push(tab);
    seen.tiles.add(tab);
    if (tab === active) selected = tab;
  }
  if (!selected) return null;
  const pane: Pane = {type, id, tabs: validated, active: selected};
  if (!Object.hasOwn(value, 'placement')) return pane;
  if (!hasKeys(placement, ['split', 'beside', 'axis', 'ratio', 'after'])) return null;
  const {split, beside, axis, ratio, after} = placement;
  if (!claimId(split, seen) || !isId(beside) || beside === id || beside === split || !isAxis(axis) || !isRatio(ratio) || typeof after !== 'boolean') return null;
  return {...pane, placement: {split, beside, axis, ratio, after}};
}

function parseTree(value: unknown, seen: Seen, depth: number): Tree | null {
  // Every leaf needs a distinct tile, so no valid root-to-leaf path is deeper.
  if (depth >= MAX_LAYOUT_TILES) return null;
  if (typeof value === 'object' && value !== null && 'type' in value && value.type === 'pane') return parsePane(value, seen);
  if (!hasKeys(value, ['type', 'id', 'axis', 'ratio', 'first', 'second']) || value.type !== 'split') return null;
  const {id, axis, ratio} = value;
  if (!claimId(id, seen) || !isAxis(axis) || !isRatio(ratio)) return null;
  const first = parseTree(value.first, seen, depth + 1);
  if (!first) return null;
  const second = parseTree(value.second, seen, depth + 1);
  return second ? {type: 'split', id, axis, ratio, first, second} : null;
}

/** Validates persisted data without replacing an invalid layout with a default. */
export function parseLayout(raw: unknown): LayoutState | null {
  if (!hasKeys(raw, ['root', 'focus', 'locked', 'maximized'], 'hidden')) return null;
  const {focus, locked, maximized} = raw;
  if (!isId(focus) || typeof locked !== 'boolean' || (maximized !== null && !isId(maximized))) return null;
  const seen: Seen = {ids: new Set(), tiles: new Set()};
  const root = parseTree(raw.root, seen, 0);
  if (!root || findNode(root, focus)?.type !== 'pane' || (maximized !== null && findNode(root, maximized)?.type !== 'pane')) return null;
  const state = {root, focus, locked, maximized};
  if (!Object.hasOwn(raw, 'hidden')) return state;
  if (!Array.isArray(raw.hidden) || raw.hidden.length > MAX_LAYOUT_TILES - seen.tiles.size) return null;
  const hidden: HiddenPane[] = [];
  for (const item of raw.hidden) {
    const pane = parsePane(item, seen, true);
    if (!pane) return null;
    hidden.push(pane);
  }
  return {...state, hidden};
}

export function decodeLayout(raw: unknown): LayoutState {
  return parseLayout(raw) ?? defaultLayout();
}
