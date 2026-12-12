import type {IconName} from '@astryxdesign/core/Icon';
import {parseUserTileInstance, type UserTileInstance} from '../../shared/api';
import type {ProfileHiddenStack, ProfileLayout, ProfileLayoutTile} from '../../shared/profiles';

export type TileIcon = IconName | 'chat' | 'notes' | 'folder' | 'script';

export type TileCatalogEntry = {
  readonly id: string;
  readonly title: string;
  readonly icon: TileIcon;
};

export const TILE_CATALOG = [
  {id: 'sidebar', title: 'Sidebar', icon: 'viewColumns'},
  {id: 'chat', title: 'Chat', icon: 'chat'},
  {id: 'composer', title: 'Composer', icon: 'arrowUp'},
  {id: 'decisions', title: 'Decisions', icon: 'checkDouble'},
  {id: 'notes', title: 'Notes', icon: 'notes'},
  {id: 'files', title: 'Files', icon: 'folder'},
  {id: 'terminal', title: 'Terminal', icon: 'script'},
  {id: 'process-manager', title: 'Process Manager', icon: 'arrowsUpDown'},
  {id: 'surfaces', title: 'Surfaces', icon: 'viewColumns'},
  {id: 'diff', title: 'Diff', icon: 'viewColumns'},
  {id: 'jam', title: 'Jam', icon: 'folder'},
  {id: 'jam.board', title: 'Jam Board', icon: 'chat'},
  {id: 'jam.graph', title: 'Jam Graph', icon: 'viewColumns'},
  {id: 'agents', title: 'Live Agents', icon: 'viewColumns'},
  {id: 'jobs', title: 'Background Jobs', icon: 'clock'},
  {id: 'session', title: 'Session tree', icon: 'arrowsUpDown'},
  {id: 'session-activity', title: 'Session Activity', icon: 'clock'},
  {id: 'btw', title: 'Side questions', icon: 'chat'},
  {id: 'harnesses', title: 'Harnesses', icon: 'wrench'},
  {id: 'tools', title: 'Tools', icon: 'wrench'},
  {id: 'usage', title: 'Usage', icon: 'clock'},
  {id: 'screen.updates', title: 'Updates', icon: 'arrowUp'},
  {id: 'appearance', title: 'Appearance', icon: 'wrench'},
  {id: 'sandbox', title: 'Sandbox', icon: 'folder'},
  {id: 'screen.sessions', title: 'Sessions', icon: 'viewColumns'},
  {id: 'screen.projects', title: 'Projects', icon: 'folder'},
  {id: 'screen.models', title: 'Models', icon: 'viewColumns'},
  {id: 'screen.agents', title: 'Agent Definitions', icon: 'notes'},
  {id: 'screen.workflows', title: 'Workflows', icon: 'arrowsUpDown'},
  {id: 'profiles', title: 'Profiles', icon: 'wrench'},
  {id: 'buttons', title: 'Buttons', icon: 'script'},
  {id: 'peers', title: 'Peers', icon: 'arrowsUpDown'},
  {id: 'screen.peers', title: 'Peers screen', icon: 'viewColumns'},
  {id: 'remote-shell', title: 'Remote shell', icon: 'script'},
  {id: 'blank', title: 'Blank', icon: 'viewColumns'},
] as const satisfies readonly TileCatalogEntry[];

export type BuiltinTile = (typeof TILE_CATALOG)[number]['id'];
export const BUILTIN_TILES: readonly BuiltinTile[] = TILE_CATALOG.map(entry => entry.id);

// Legacy tile IDs used when decoding Electron layouts or applying profile layouts.
export const LEGACY_TILE_IDS: Readonly<Record<string, BuiltinTile>> = {
  'screen.decisions': 'decisions',
};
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
export const MAX_LAYOUT_TILES = 64;

const LAYOUT_EDIT_ACTIONS: Readonly<Record<LayoutAction['type'], boolean>> = {
  focus: false, maximize: false, lock: false, select: false,
  open: true, close: true, move: true, resize: true, hide: true, restore: true, swap: true, replace: true, reset: true,
};

/** Whether an action changes what a profile stores; focus, selection, lock and maximize do not. */
export function isLayoutEdit(action: LayoutAction): boolean {
  return LAYOUT_EDIT_ACTIONS[action.type];
}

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

export function adjacentPane(node: Tree, last: boolean): Pane {
  while (node.type === 'split') node = last ? node.second : node.first;
  return node;
}

export type PaneDirection = 'left' | 'right' | 'up' | 'down';

type PaneRect = {
  readonly id: string;
  readonly left: number;
  readonly top: number;
  readonly right: number;
  readonly bottom: number;
};

const GEOMETRY_EPSILON = 1e-9;

function collectPaneRects(
  node: Tree,
  left = 0,
  top = 0,
  width = 1,
  height = 1,
  result: PaneRect[] = [],
): PaneRect[] {
  if (node.type === 'pane') {
    result.push({id: node.id, left, top, right: left + width, bottom: top + height});
    return result;
  }
  if (node.axis === 'row') {
    const firstWidth = width * node.ratio;
    collectPaneRects(node.first, left, top, firstWidth, height, result);
    collectPaneRects(node.second, left + firstWidth, top, width - firstWidth, height, result);
  } else {
    const firstHeight = height * node.ratio;
    collectPaneRects(node.first, left, top, width, firstHeight, result);
    collectPaneRects(node.second, left, top + firstHeight, width, height - firstHeight, result);
  }
  return result;
}

/** Finds the closest adjacent pane in `direction` using normalized split-tree geometry. */
export function adjacentPaneInDirection(
  tree: Tree,
  paneId: string,
  direction: PaneDirection,
): string | null {
  const rects = collectPaneRects(tree);
  const source = rects.find(rect => rect.id === paneId);
  if (!source) return null;

  const horizontal = direction === 'left' || direction === 'right';
  const sourceCenter = horizontal
    ? (source.top + source.bottom) / 2
    : (source.left + source.right) / 2;

  let best: {
    id: string;
    gap: number;
    overlap: number;
    centerDist: number;
    top: number;
    left: number;
  } | null = null;

  for (const candidate of rects) {
    if (candidate.id === source.id) continue;
    const gap = direction === 'left' ? source.left - candidate.right
      : direction === 'right' ? candidate.left - source.right
      : direction === 'up' ? source.top - candidate.bottom
      : candidate.top - source.bottom;
    if (gap < -GEOMETRY_EPSILON) continue;

    const overlap = horizontal
      ? Math.min(candidate.bottom, source.bottom) - Math.max(candidate.top, source.top)
      : Math.min(candidate.right, source.right) - Math.max(candidate.left, source.left);
    if (overlap <= GEOMETRY_EPSILON) continue;

    const candidateCenter = horizontal
      ? (candidate.top + candidate.bottom) / 2
      : (candidate.left + candidate.right) / 2;
    const centerDist = Math.abs(candidateCenter - sourceCenter);

    if (
      !best ||
      gap < best.gap - GEOMETRY_EPSILON ||
      (Math.abs(gap - best.gap) <= GEOMETRY_EPSILON && (
        overlap > best.overlap + GEOMETRY_EPSILON ||
        (Math.abs(overlap - best.overlap) <= GEOMETRY_EPSILON && (
          centerDist < best.centerDist - GEOMETRY_EPSILON ||
          (Math.abs(centerDist - best.centerDist) <= GEOMETRY_EPSILON && (
            candidate.top < best.top - GEOMETRY_EPSILON ||
            (Math.abs(candidate.top - best.top) <= GEOMETRY_EPSILON && candidate.left < best.left - GEOMETRY_EPSILON)
          ))
        ))
      ))
    ) {
      best = {id: candidate.id, gap, overlap, centerDist, top: candidate.top, left: candidate.left};
    }
  }
  return best?.id ?? null;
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
    const tabs = target.active === 'blank' && target.tabs.length === 1 ? [] : target.tabs.slice();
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
      // A blank layout has a real, persistable pane until the user picks its first tile.
      const tabs = pane.active === 'blank' && pane.tabs.length === 1 ? [action.tile] : [...pane.tabs, action.tile];
      const root = replaceNode(state.root, pane.id, {...pane, tabs, active: action.tile});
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
type ReadContext = {
  repair: boolean;
  ids: Set<string>;
  tiles: Set<Tile>;
  rawPaneIds: Set<string>;
  rawTabCount: number;
  focus: string;
};
type PaneResult<T extends Pane> =
  | {malformed: true}
  | {malformed: false; tree: T | null; hasFocus: boolean};
type TreeResult =
  | {malformed: true}
  | {malformed: false; tree: Tree | null; hasFocus: boolean};

const MAX_RAW_TILE_ID_LENGTH = 256;
const builtinTileSet = new Set<string>(BUILTIN_TILES);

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

function claimId(id: unknown, ids: Set<string>): id is string {
  if (!isId(id) || ids.has(id)) return false;
  ids.add(id);
  return true;
}

export function isBuiltinTile(tile: unknown): tile is BuiltinTile {
  return typeof tile === 'string' && builtinTileSet.has(tile);
}

export function isTile(tile: unknown): tile is Tile {
  return isBuiltinTile(tile) || parseUserTileInstance(tile) !== null;
}

export function resolveTileId(raw: string): Tile | null {
  const mapped = Object.hasOwn(LEGACY_TILE_IDS, raw) ? LEGACY_TILE_IDS[raw] : raw;
  return isTile(mapped) ? mapped : null;
}

function isAxis(axis: unknown): axis is Split['axis'] {
  return axis === 'row' || axis === 'column';
}

function isRatio(ratio: unknown): ratio is number {
  return typeof ratio === 'number' && ratio >= MIN_RATIO && ratio <= MAX_RATIO;
}

function readPane(value: unknown, ctx: ReadContext, hidden: false): PaneResult<Pane>;
function readPane(value: unknown, ctx: ReadContext, hidden: true): PaneResult<HiddenPane>;
function readPane(value: unknown, ctx: ReadContext, hidden: boolean): PaneResult<HiddenPane> {
  if (!hasKeys(value, ['type', 'id', 'tabs', 'active'], hidden ? 'placement' : undefined)) return {malformed: true};
  const {type, id, tabs, active, placement} = value;
  if (type !== 'pane' || !claimId(id, ctx.ids) || !Array.isArray(tabs) || !tabs.length) return {malformed: true};
  if (ctx.repair) {
    if (ctx.ids.size > MAX_LAYOUT_TILES * 4 || tabs.length > MAX_LAYOUT_TILES * 2 ||
      ctx.rawTabCount + tabs.length > MAX_LAYOUT_TILES * 2) return {malformed: true};
    ctx.rawTabCount += tabs.length;
  } else if (tabs.length > MAX_LAYOUT_TILES - ctx.tiles.size) {
    return {malformed: true};
  }
  if (typeof active !== 'string' || active.length === 0 || active.length > MAX_RAW_TILE_ID_LENGTH) {
    return {malformed: true};
  }
  ctx.rawPaneIds.add(id);

  const validated: Tile[] = [];
  for (const rawTab of tabs) {
    if (ctx.repair) {
      if (typeof rawTab !== 'string' || rawTab.length === 0 || rawTab.length > MAX_RAW_TILE_ID_LENGTH) {
        return {malformed: true};
      }
      const tile = resolveTileId(rawTab);
      if (tile === null || ctx.tiles.has(tile)) continue;
      if (ctx.tiles.size >= MAX_LAYOUT_TILES) return {malformed: true};
      ctx.tiles.add(tile);
      validated.push(tile);
    } else {
      if (!isTile(rawTab) || ctx.tiles.has(rawTab)) return {malformed: true};
      ctx.tiles.add(rawTab);
      validated.push(rawTab);
    }
  }

  let validPlacement: Placement | undefined;
  if (Object.hasOwn(value, 'placement')) {
    if (!hasKeys(placement, ['split', 'beside', 'axis', 'ratio', 'after'])) return {malformed: true};
    const {split, beside, axis, ratio, after} = placement;
    if (!claimId(split, ctx.ids) || !isId(beside) || beside === id || beside === split ||
      !isAxis(axis) || !isRatio(ratio) || typeof after !== 'boolean') return {malformed: true};
    validPlacement = {split, beside, axis, ratio, after};
  }

  const hasFocus = id === ctx.focus;
  if (!validated.length) return {malformed: false, tree: null, hasFocus};

  let selected: Tile | undefined;
  if (ctx.repair) {
    const resolvedActive = resolveTileId(active);
    selected = resolvedActive !== null && validated.includes(resolvedActive) ? resolvedActive : validated[0];
  } else {
    selected = validated.find(tab => tab === active);
    if (!selected) return {malformed: true};
  }

  const pane: HiddenPane = validPlacement
    ? {type, id, tabs: validated, active: selected, placement: validPlacement}
    : {type, id, tabs: validated, active: selected};
  return {malformed: false, tree: pane, hasFocus};
}

function readTree(value: unknown, ctx: ReadContext, depth: number): TreeResult {
  // Every leaf needs a distinct tile, so no valid root-to-leaf path is deeper.
  if (depth >= MAX_LAYOUT_TILES) return {malformed: true};
  if (value !== null && typeof value === 'object' && Object.hasOwn(value, 'type') && (value as RecordValue).type === 'pane') {
    return readPane(value, ctx, false);
  }
  if (!hasKeys(value, ['type', 'id', 'axis', 'ratio', 'first', 'second']) || value.type !== 'split') return {malformed: true};
  const {id, axis, ratio} = value;
  if (!claimId(id, ctx.ids) || !isAxis(axis) || !isRatio(ratio)) return {malformed: true};
  if (ctx.repair && ctx.ids.size > MAX_LAYOUT_TILES * 4) return {malformed: true};
  const first = readTree(value.first, ctx, depth + 1);
  if (first.malformed) return first;
  const second = readTree(value.second, ctx, depth + 1);
  if (second.malformed) return second;
  const hasFocus = first.hasFocus || second.hasFocus;
  if (!first.tree && !second.tree) return {malformed: false, tree: null, hasFocus};
  if (!first.tree) {
    if (first.hasFocus) ctx.focus = adjacentPane(second.tree!, false).id;
    return {malformed: false, tree: second.tree, hasFocus};
  }
  if (!second.tree) {
    if (second.hasFocus) ctx.focus = adjacentPane(first.tree, true).id;
    return {malformed: false, tree: first.tree, hasFocus};
  }
  return {malformed: false, tree: {type: 'split', id, axis, ratio, first: first.tree, second: second.tree}, hasFocus};
}

function readLayout(raw: unknown, repair: boolean): LayoutState | null {
  if (!hasKeys(raw, ['root', 'focus', 'locked', 'maximized'], 'hidden')) return null;
  const {focus, locked, maximized} = raw;
  if (!isId(focus) || typeof locked !== 'boolean' || (maximized !== null && !isId(maximized))) return null;
  const ctx: ReadContext = {
    repair,
    ids: new Set(),
    tiles: new Set(),
    rawPaneIds: new Set(),
    rawTabCount: 0,
    focus,
  };
  const rootResult = readTree(raw.root, ctx, 0);
  if (rootResult.malformed || !rootResult.hasFocus) return null;
  if (maximized !== null && !ctx.rawPaneIds.has(maximized)) return null;
  const root = rootResult.tree;
  if (!root) return null;
  const resolvedMaximized = maximized !== null && findNode(root, maximized)?.type === 'pane' ? maximized : null;
  const state: LayoutState = {root, focus: ctx.focus, locked, maximized: resolvedMaximized};
  if (!Object.hasOwn(raw, 'hidden')) return state;
  if (!Array.isArray(raw.hidden) || raw.hidden.length > MAX_LAYOUT_TILES - (repair ? 0 : ctx.tiles.size)) return null;
  const hidden: HiddenPane[] = [];
  for (const item of raw.hidden) {
    const paneResult = readPane(item, ctx, true);
    if (paneResult.malformed) return null;
    if (paneResult.tree) hidden.push(paneResult.tree);
  }
  return {...state, hidden};
}

/** Validates persisted data without replacing an invalid layout with a default. */
export function parseLayout(raw: unknown): LayoutState | null {
  return readLayout(raw, false);
}

/** Decodes persisted data, aliasing legacy tile IDs and collapsing unknown or duplicate tabs. */
export function decodeLayout(raw: unknown): LayoutState {
  return readLayout(raw, true) ?? defaultLayout();
}

const PROFILE_USER_TAB = /^tile\.([a-z0-9-]+)(?:#[1-9][0-9]*)?$/;
const PROFILE_BAR_TAB = /^bar\.[a-z0-9-]+$/;
const PROFILE_TAB_IDS: ReadonlyMap<Tile, string> = new Map(
  Object.entries(LEGACY_TILE_IDS).map(([legacy, tile]) => [tile, legacy] as const),
);

/**
 * Maps a tab ID from an `omgui-settings::app` profile layout to an Electron tile: legacy
 * IDs through `LEGACY_TILE_IDS`, scripted tiles (`tile.<id>`, `tile.<id>#<n>`) to a new
 * user tile instance, and tile-placed button bars (`bar.<id>`) to the Buttons tile.
 */
export function profileTabToTile(tab: string, newInstanceId: () => string = () => crypto.randomUUID()): Tile | null {
  const user = PROFILE_USER_TAB.exec(tab);
  if (user) return resolveTileId(`user:${user[1]}:${newInstanceId()}`);
  if (PROFILE_BAR_TAB.test(tab)) return 'buttons';
  return resolveTileId(tab);
}

function profileRatio(ratio: number): number {
  return Number.isFinite(ratio) ? Math.min(MAX_RATIO, Math.max(MIN_RATIO, ratio)) : 0.5;
}

/**
 * Converts a profile layout into an Electron layout. Tabs Electron does not know are
 * dropped, detached windows open as tabs in the focused pane, and hidden stacks keep
 * their restore position beside the pane that holds their anchor tab.
 */
export function profileLayoutToElectronLayout(
  layout: ProfileLayout,
  newInstanceId: () => string = () => crypto.randomUUID(),
): LayoutState {
  let panes = 0;
  let splits = 0;
  const paneByTab = new Map<string, string>();
  const paneRecords = new Map<string, {tabs: string[]}>();
  let firstPane: string | undefined;
  let chatPane: string | undefined;

  function stack(rawTabs: readonly string[], active: number): {id: string; tabs: string[]; active: string} {
    const id = `pane-${++panes}`;
    const tabs: string[] = [];
    let selected: string | undefined;
    rawTabs.forEach((raw, index) => {
      const tile = profileTabToTile(raw, newInstanceId);
      if (!tile) return;
      tabs.push(tile);
      if (index === active) selected = tile;
    });
    // An all-unknown stack keeps a placeholder so decoding collapses it like any empty pane.
    if (!tabs.length) tabs.push('unknown');
    return {id, tabs, active: selected ?? tabs[0]};
  }

  function convert(node: ProfileLayoutTile): RecordValue {
    if ('split' in node) {
      return {
        type: 'split', id: `split-${++splits}`, axis: node.split, ratio: profileRatio(node.ratio),
        first: convert(node.a), second: convert(node.b),
      };
    }
    const pane = stack(node.tabs, node.active);
    firstPane ??= pane.id;
    if (pane.tabs.includes('chat')) chatPane ??= pane.id;
    for (const raw of node.tabs) if (!paneByTab.has(raw)) paneByTab.set(raw, pane.id);
    const record = {type: 'pane', ...pane};
    paneRecords.set(pane.id, record);
    return record;
  }

  const root = convert(layout.main);
  const focus = chatPane ?? firstPane!;
  const hidden: RecordValue[] = layout.hidden.map(entry => {
    const pane = stack(entry.tabs, entry.active);
    const beside = paneByTab.get(entry.beside);
    return beside
      ? {type: 'pane', ...pane, placement: {
        split: `split-${++splits}`, beside, axis: entry.axis, ratio: profileRatio(entry.ratio), after: entry.after,
      }}
      : {type: 'pane', ...pane};
  });
  const focused = paneRecords.get(focus)!;
  for (const window of layout.windows) {
    const tile = profileTabToTile(window.tab, newInstanceId);
    if (tile) focused.tabs.push(tile);
  }
  return decodeLayout({root, focus, locked: false, maximized: null, hidden});
}

/**
 * Converts an Electron layout into the stored profile format: legacy IDs are
 * restored and user tile instances become `tile.<id>` tabs.
 */
export function electronLayoutToProfileLayout(state: LayoutState): ProfileLayout {
  const instances = new Map<string, number>();
  const tabs = new Map<Tile, string>();
  function tab(tile: Tile): string {
    let mapped = tabs.get(tile);
    if (mapped) return mapped;
    const user = parseUserTileInstance(tile);
    if (user) {
      const n = (instances.get(user.definitionId) ?? 0) + 1;
      instances.set(user.definitionId, n);
      mapped = n === 1 ? `tile.${user.definitionId}` : `tile.${user.definitionId}#${n}`;
    } else {
      mapped = PROFILE_TAB_IDS.get(tile) ?? tile;
    }
    tabs.set(tile, mapped);
    return mapped;
  }
  function stack(pane: Pane): {tabs: string[]; active: number} {
    return {tabs: pane.tabs.map(tab), active: Math.max(0, pane.tabs.indexOf(pane.active))};
  }
  function convert(node: Tree): ProfileLayoutTile {
    if (node.type === 'pane') return stack(node);
    return {split: node.axis, ratio: profileRatio(node.ratio), a: convert(node.first), b: convert(node.second)};
  }

  const main = convert(state.root);
  const fallback = findNode(state.root, state.focus) ?? state.root;
  const hidden: ProfileHiddenStack[] = (state.hidden ?? []).map(pane => {
    const anchor = (pane.placement && findNode(state.root, pane.placement.beside)) || fallback;
    const first = adjacentPane(anchor, false);
    const last = adjacentPane(anchor, true);
    return {
      ...stack(pane),
      beside: tab(first.active),
      besideEnd: first === last ? null : tab(last.active),
      axis: pane.placement?.axis ?? 'row',
      after: pane.placement?.after ?? true,
      ratio: profileRatio(pane.placement?.ratio ?? 0.5),
    };
  });
  return {main, hidden, windows: []};
}

/**
 * The layout to store when leaving a profile. An untouched layout returns nothing, so a
 * switch never rewrites unsupported detached windows or tabs this app does not know.
 */
export function profileLayoutForSave(layout: LayoutState | undefined, dirty: boolean): ProfileLayout | undefined {
  return layout && dirty ? electronLayoutToProfileLayout(layout) : undefined;
}
