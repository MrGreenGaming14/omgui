import {randomUUID} from 'node:crypto';
import {constants} from 'node:fs';
import {mkdir, open, rename, rm} from 'node:fs/promises';
import {join} from 'node:path';
import {isBuiltinTile, parseUserTileInstance, type Tile} from '../../features/tiling/shared/layout';

export const WINDOW_PLACEMENT_FILE = 'electron-window-placement.json';
export const MAX_WINDOW_PLACEMENT_BYTES = 131_072;
export const MAIN_WINDOW_TILE_KEY = 'main';
export const MAIN_WINDOW_MIN_SIZE: WindowMinimumSize = {minWidth: 360, minHeight: 280};
export const DETACHED_WINDOW_MIN_SIZE: WindowMinimumSize = {minWidth: 320, minHeight: 240};

const DEFAULT_SAVE_DEBOUNCE_MS = 250;
const MAX_SLUG_LENGTH = 128;
const INT32_MIN = -2_147_483_648;
const INT32_MAX = 2_147_483_647;
const BASE_STORE_BYTES = Buffer.byteLength('{"version":1,"profiles":{}}', 'utf8');
const RESERVED_SLUGS = new Set([
  'con', 'prn', 'aux', 'nul',
  'com1', 'com2', 'com3', 'com4', 'com5', 'com6', 'com7', 'com8', 'com9',
  'lpt1', 'lpt2', 'lpt3', 'lpt4', 'lpt5', 'lpt6', 'lpt7', 'lpt8', 'lpt9',
]);

export interface WindowBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface WindowMinimumSize {
  minWidth: number;
  minHeight: number;
}

export interface WindowPlacement {
  bounds: WindowBounds;
  maximized: boolean;
}

export interface ClampedPlacement {
  bounds: WindowBounds;
  maximized: boolean;
  minWidth: number;
  minHeight: number;
}

export interface DisplayWorkArea {
  workArea: WindowBounds;
}

export interface PlacementScreen {
  getAllDisplays(): readonly DisplayWorkArea[];
  getPrimaryDisplay(): DisplayWorkArea;
  getDisplayMatching(rect: WindowBounds): DisplayWorkArea;
}

export type WindowPlacementEvent =
  | 'move'
  | 'resize'
  | 'maximize'
  | 'unmaximize'
  | 'show'
  | 'hide'
  | 'close'
  | 'closed';

export interface ManagedWindow {
  isDestroyed(): boolean;
  isVisible(): boolean;
  isMaximized(): boolean;
  isMinimized(): boolean;
  isFullScreen(): boolean;
  getBounds(): WindowBounds;
  getNormalBounds?(): WindowBounds;
  setBounds(bounds: WindowBounds): void;
  setMinimumSize(width: number, height: number): void;
  maximize(): void;
  unmaximize(): void;
  on(event: WindowPlacementEvent, listener: () => void): unknown;
}

export interface AttachedWindowPlacement {
  hasSavedOrModified(): boolean;
}

export interface WindowPlacementOptions {
  dataDir: string;
  filePath?: string;
  screen: PlacementScreen;
  initialProfileSlug?: string;
  debounceMs?: number;
  maxBytes?: number;
  platform?: NodeJS.Platform;
  warn?: (message: string, error?: unknown) => void;
}

export interface StoredPlacementFile {
  version: 1;
  profiles: Record<string, Record<string, WindowPlacement>>;
}

interface WindowTracker {
  window: ManagedWindow;
  tileKey: string;
  getProfileSlug: () => string;
  lastNormalBounds: WindowBounds | undefined;
  maximized: boolean;
  pendingPlacement: ClampedPlacement | undefined;
  suppressDepth: number;
  userModified: boolean;
  timer: ReturnType<typeof setTimeout> | undefined;
  closed: boolean;
  retired: boolean;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (value === null || typeof value !== 'object') return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function hasExactKeys(value: unknown, keys: readonly string[]): value is Record<string, unknown> {
  if (!isPlainObject(value)) return false;
  const own = Reflect.ownKeys(value);
  return own.length === keys.length && keys.every(key => Object.hasOwn(value, key));
}

function clampInt32(value: number, min = INT32_MIN, max = INT32_MAX): number {
  const rounded = Math.round(value);
  return Math.max(min, Math.min(max, rounded));
}

export function stableProfileSlug(value: unknown): string | null {
  if (typeof value !== 'string' || value.length === 0 || value.length > MAX_SLUG_LENGTH) return null;
  if (/[^a-z0-9-]/.test(value) || RESERVED_SLUGS.has(value)) return null;
  return value;
}

export function tilePlacementKey(tile: Tile): string | null {
  if (parseUserTileInstance(tile)) return tile;
  if (isBuiltinTile(tile)) return `tile:${tile}`;
  return null;
}

export function parseStoredTileKey(value: unknown): string | null {
  if (value === MAIN_WINDOW_TILE_KEY) return MAIN_WINDOW_TILE_KEY;
  if (typeof value !== 'string') return null;
  if (value.startsWith('tile:')) return isBuiltinTile(value.slice(5)) ? value : null;
  return parseUserTileInstance(value) ? value : null;
}

function readBounds(value: unknown, strict: boolean): WindowBounds | undefined {
  if (strict ? !hasExactKeys(value, ['x', 'y', 'width', 'height']) : (!value || typeof value !== 'object')) {
    return undefined;
  }
  const raw = value as Partial<WindowBounds>;
  if (
    typeof raw.x !== 'number' || !Number.isFinite(raw.x) ||
    typeof raw.y !== 'number' || !Number.isFinite(raw.y) ||
    typeof raw.width !== 'number' || !Number.isFinite(raw.width) ||
    typeof raw.height !== 'number' || !Number.isFinite(raw.height)
  ) {
    return undefined;
  }
  const width = clampInt32(raw.width, 0, INT32_MAX);
  const height = clampInt32(raw.height, 0, INT32_MAX);
  if (width <= 0 || height <= 0) return undefined;
  return {
    x: clampInt32(raw.x),
    y: clampInt32(raw.y),
    width,
    height,
  };
}

function parsePlacementEntry(value: unknown): WindowPlacement | undefined {
  if (!hasExactKeys(value, ['bounds', 'maximized'])) return undefined;
  if (typeof value.maximized !== 'boolean') return undefined;
  const bounds = readBounds(value.bounds, true);
  if (!bounds) return undefined;
  return {bounds, maximized: value.maximized};
}

export function parseWindowPlacementStore(raw: unknown): Map<string, Map<string, WindowPlacement>> {
  const result = new Map<string, Map<string, WindowPlacement>>();
  if (!hasExactKeys(raw, ['version', 'profiles']) || raw.version !== 1 || !isPlainObject(raw.profiles)) {
    return result;
  }
  for (const [slug, profileValue] of Object.entries(raw.profiles)) {
    const validSlug = stableProfileSlug(slug);
    if (!validSlug || !isPlainObject(profileValue)) continue;
    const entries = new Map<string, WindowPlacement>();
    for (const [key, entryValue] of Object.entries(profileValue)) {
      const validKey = parseStoredTileKey(key);
      if (!validKey) continue;
      const entry = parsePlacementEntry(entryValue);
      if (!entry) continue;
      entries.set(validKey, entry);
    }
    if (entries.size > 0) result.set(validSlug, entries);
  }
  return result;
}

export function platformMinimumSize(
  minimum: WindowMinimumSize,
  platform: NodeJS.Platform = process.platform,
): WindowMinimumSize {
  const floorWidth = platform === 'win32' ? 136 : 120;
  const floorHeight = platform === 'win32' ? 39 : 48;
  const minWidth = Number.isFinite(minimum.minWidth) && minimum.minWidth > 0
    ? clampInt32(minimum.minWidth, floorWidth, INT32_MAX)
    : floorWidth;
  const minHeight = Number.isFinite(minimum.minHeight) && minimum.minHeight > 0
    ? clampInt32(minimum.minHeight, floorHeight, INT32_MAX)
    : floorHeight;
  return {minWidth, minHeight};
}

function validWorkArea(display: DisplayWorkArea | null | undefined): WindowBounds | undefined {
  return display && typeof display === 'object' ? readBounds(display.workArea, false) : undefined;
}

function selectWorkArea(bounds: WindowBounds, screen: PlacementScreen): WindowBounds | undefined {
  const displays = screen.getAllDisplays();
  let bestArea = 0;
  let bestWorkArea: WindowBounds | undefined;
  for (const display of displays) {
    const work = validWorkArea(display);
    if (!work) continue;
    const left = Math.max(bounds.x, work.x);
    const top = Math.max(bounds.y, work.y);
    const right = Math.min(bounds.x + bounds.width, work.x + work.width);
    const bottom = Math.min(bounds.y + bounds.height, work.y + work.height);
    if (right <= left || bottom <= top) continue;
    const area = (right - left) * (bottom - top);
    if (area > bestArea) {
      bestArea = area;
      bestWorkArea = work;
    }
  }
  if (bestWorkArea) return bestWorkArea;
  const matched = validWorkArea(screen.getDisplayMatching(bounds));
  if (matched) return matched;
  const primary = validWorkArea(screen.getPrimaryDisplay());
  if (primary) return primary;
  for (const display of displays) {
    const work = validWorkArea(display);
    if (work) return work;
  }
  return undefined;
}

export function clampWindowPlacement(
  placement: WindowPlacement,
  screen: PlacementScreen,
  minimum: WindowMinimumSize,
  platform: NodeJS.Platform = process.platform,
): ClampedPlacement | null {
  if (
    !Number.isFinite(placement.bounds.x) ||
    !Number.isFinite(placement.bounds.y) ||
    !Number.isFinite(placement.bounds.width) ||
    !Number.isFinite(placement.bounds.height)
  ) {
    return null;
  }
  const safeBounds: WindowBounds = {
    x: clampInt32(placement.bounds.x),
    y: clampInt32(placement.bounds.y),
    width: clampInt32(placement.bounds.width, 1, INT32_MAX),
    height: clampInt32(placement.bounds.height, 1, INT32_MAX),
  };
  const workArea = selectWorkArea(safeBounds, screen);
  if (!workArea) return null;
  const {minWidth: reqMinW, minHeight: reqMinH} = platformMinimumSize(minimum, platform);
  const minWidth = Math.min(reqMinW, workArea.width);
  const minHeight = Math.min(reqMinH, workArea.height);
  const width = Math.max(minWidth, Math.min(safeBounds.width, workArea.width));
  const height = Math.max(minHeight, Math.min(safeBounds.height, workArea.height));
  const maxX = clampInt32(workArea.x + Math.max(0, workArea.width - width));
  const maxY = clampInt32(workArea.y + Math.max(0, workArea.height - height));
  const x = Math.max(workArea.x, Math.min(safeBounds.x, maxX));
  const y = Math.max(workArea.y, Math.min(safeBounds.y, maxY));
  return {
    bounds: {x, y, width, height},
    maximized: placement.maximized,
    minWidth,
    minHeight,
  };
}

function boundsEqual(a: WindowBounds, b: WindowBounds): boolean {
  return a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height;
}

function readWindowNormalBounds(win: ManagedWindow): WindowBounds | undefined {
  return readBounds(typeof win.getNormalBounds === 'function' ? win.getNormalBounds() : win.getBounds(), false);
}

function serializeStore(store: Map<string, Map<string, WindowPlacement>>): StoredPlacementFile {
  const profiles: Record<string, Record<string, WindowPlacement>> = Object.create(null);
  for (const [slug, windows] of store) {
    if (windows.size === 0) continue;
    const serializedWindows: Record<string, WindowPlacement> = Object.create(null);
    for (const [key, entry] of windows) {
      serializedWindows[key] = {
        bounds: {...entry.bounds},
        maximized: entry.maximized,
      };
    }
    profiles[slug] = serializedWindows;
  }
  return {version: 1, profiles};
}

function boundStoreToByteLimit(
  store: Map<string, Map<string, WindowPlacement>>,
  activeSlug: string,
  maxBytes: number,
): StoredPlacementFile {
  const full = serializeStore(store);
  if (Buffer.byteLength(JSON.stringify(full), 'utf8') <= maxBytes) return full;

  const tiers: Array<Array<{slug: string; key: string; entry: WindowPlacement}>> = [[], [], [], []];
  for (const [slug, windows] of [...store.entries()].reverse()) {
    for (const [key, entry] of [...windows.entries()].reverse()) {
      const rank =
        slug === activeSlug && key === MAIN_WINDOW_TILE_KEY ? 0 :
        key === MAIN_WINDOW_TILE_KEY ? 1 :
        slug === activeSlug ? 2 : 3;
      tiers[rank].push({slug, key, entry});
    }
  }

  const kept = new Map<string, Map<string, WindowPlacement>>();
  let usedBytes = BASE_STORE_BYTES;
  for (const tier of tiers) {
    for (const item of tier) {
      const hasProfile = kept.has(item.slug);
      const profileOverhead = hasProfile ? 0 : Buffer.byteLength(JSON.stringify(item.slug), 'utf8') + 4;
      const entryOverhead =
        Buffer.byteLength(JSON.stringify(item.key), 'utf8') +
        Buffer.byteLength(JSON.stringify(item.entry), 'utf8') + 2;
      if (usedBytes + profileOverhead + entryOverhead > maxBytes) continue;
      usedBytes += profileOverhead + entryOverhead;
      let profileMap = kept.get(item.slug);
      if (!profileMap) {
        profileMap = new Map();
        kept.set(item.slug, profileMap);
      }
      profileMap.set(item.key, item.entry);
    }
  }

  store.clear();
  for (const [slug, windows] of [...kept.entries()].reverse()) {
    store.set(slug, new Map([...windows.entries()].reverse()));
  }
  return serializeStore(store);
}

async function readPlacementFile(filePath: string, warn: (message: string, error?: unknown) => void): Promise<Map<string, Map<string, WindowPlacement>>> {
  try {
    const file = await open(filePath, constants.O_RDONLY | constants.O_NONBLOCK | constants.O_NOFOLLOW);
    try {
      const stat = await file.stat();
      if (!stat.isFile() || stat.size === 0 || stat.size > MAX_WINDOW_PLACEMENT_BYTES) {
        if (stat.size > MAX_WINDOW_PLACEMENT_BYTES) {
          warn('Window placement file exceeds size limit; ignoring saved placement.');
        }
        return new Map();
      }
      const bytes = Buffer.allocUnsafe(stat.size + 1);
      let length = 0;
      while (length < bytes.length) {
        const {bytesRead} = await file.read(bytes, length, bytes.length - length);
        if (!bytesRead) break;
        length += bytesRead;
      }
      if (length === bytes.length) return new Map();
      const text = new TextDecoder('utf-8', {fatal: true}).decode(bytes.subarray(0, length));
      return parseWindowPlacementStore(JSON.parse(text));
    } finally {
      await file.close();
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'ENOENT') {
      warn('Unable to read window placement:', error);
    }
    return new Map();
  }
}

export async function writePlacementFile(
  dataDir: string,
  filePath: string,
  data: StoredPlacementFile,
  maxBytes = MAX_WINDOW_PLACEMENT_BYTES,
): Promise<void> {
  const limit = Math.min(maxBytes, MAX_WINDOW_PLACEMENT_BYTES);
  const json = JSON.stringify(data);
  if (Buffer.byteLength(json, 'utf8') > limit) {
    throw new RangeError('Window placement exceeds maximum size');
  }
  await mkdir(dataDir, {recursive: true, mode: 0o700});
  const temp = `${filePath}.${randomUUID()}.tmp`;
  const file = await open(temp, 'wx', 0o600);
  try {
    try {
      await file.writeFile(json, 'utf8');
      await file.sync();
    } finally {
      await file.close();
    }
    await rename(temp, filePath);
  } catch (error) {
    await rm(temp, {force: true});
    throw error;
  }
}

export function createWindowPlacement(options: WindowPlacementOptions) {
  const filePath = options.filePath ?? join(options.dataDir, WINDOW_PLACEMENT_FILE);
  const debounceMs = options.debounceMs ?? DEFAULT_SAVE_DEBOUNCE_MS;
  const maxBytes = Math.min(options.maxBytes ?? MAX_WINDOW_PLACEMENT_BYTES, MAX_WINDOW_PLACEMENT_BYTES);
  const platform = options.platform ?? process.platform;
  const warn = options.warn ?? ((message: string, error?: unknown) => console.warn(message, error));

  let activeSlug = stableProfileSlug(options.initialProfileSlug) ?? 'default';
  let store = new Map<string, Map<string, WindowPlacement>>();
  let writeQueue = Promise.resolve();
  let mainTracker: WindowTracker | undefined;
  const openTrackers = new Set<WindowTracker>();

  function getStoredPlacement(tileKey: string, slug: string): WindowPlacement | undefined {
    return store.get(slug)?.get(tileKey);
  }

  function setStoredPlacement(slug: string, tileKey: string, entry: WindowPlacement): boolean {
    let profileMap = store.get(slug);
    const existing = profileMap?.get(tileKey);
    if (existing && existing.maximized === entry.maximized && boundsEqual(existing.bounds, entry.bounds)) {
      return false;
    }
    if (!profileMap) {
      profileMap = new Map();
    } else {
      store.delete(slug);
      profileMap.delete(tileKey);
    }
    profileMap.set(tileKey, {bounds: {...entry.bounds}, maximized: entry.maximized});
    store.set(slug, profileMap);
    return true;
  }

  function enqueueWrite(): void {
    const snapshot = boundStoreToByteLimit(store, activeSlug, maxBytes);
    writeQueue = writeQueue
      .then(() => writePlacementFile(options.dataDir, filePath, snapshot, maxBytes))
      .catch(error => {
        warn('Unable to save window placement:', error);
      });
  }

  function applyPlacementToWindow(window: ManagedWindow, placement: ClampedPlacement, tracker?: WindowTracker): void {
    if (window.isDestroyed()) return;
    if (!window.isVisible() && (placement.maximized || window.isMaximized())) {
      if (tracker) {
        tracker.pendingPlacement = {
          bounds: {...placement.bounds},
          maximized: placement.maximized,
          minWidth: placement.minWidth,
          minHeight: placement.minHeight,
        };
      }
      if (!window.isMaximized()) {
        if (tracker) tracker.suppressDepth += 1;
        try {
          window.setMinimumSize(placement.minWidth, placement.minHeight);
          window.setBounds(placement.bounds);
        } finally {
          if (tracker) tracker.suppressDepth -= 1;
        }
      }
      return;
    }
    if (tracker) {
      tracker.pendingPlacement = undefined;
      tracker.suppressDepth += 1;
    }
    try {
      if (window.isMaximized()) window.unmaximize();
      window.setMinimumSize(placement.minWidth, placement.minHeight);
      window.setBounds(placement.bounds);
      if (placement.maximized) window.maximize();
    } finally {
      if (tracker) tracker.suppressDepth -= 1;
    }
  }

  function captureTracker(tracker: WindowTracker): WindowPlacement | undefined {
    if (tracker.closed || tracker.retired || tracker.window.isDestroyed()) return undefined;
    const win = tracker.window;
    if (tracker.pendingPlacement && !win.isVisible()) {
      tracker.lastNormalBounds = {...tracker.pendingPlacement.bounds};
      tracker.maximized = tracker.pendingPlacement.maximized;
      return {bounds: {...tracker.pendingPlacement.bounds}, maximized: tracker.pendingPlacement.maximized};
    }
    const minimized = win.isMinimized();
    const fullScreen = win.isFullScreen();
    const maximized = minimized ? tracker.maximized : win.isMaximized();
    tracker.maximized = maximized;

    if (!minimized && !fullScreen) {
      const current = readBounds(win.getBounds(), false);
      const rawNormal = readWindowNormalBounds(win);
      if (!maximized) {
        const next = rawNormal ?? current;
        if (next) tracker.lastNormalBounds = next;
      } else if (rawNormal && (!current || !boundsEqual(rawNormal, current) || !tracker.lastNormalBounds)) {
        tracker.lastNormalBounds = rawNormal;
      }
    }

    if (!tracker.lastNormalBounds) return undefined;
    return {bounds: {...tracker.lastNormalBounds}, maximized};
  }

  function clearTrackerTimer(tracker: WindowTracker): boolean {
    if (tracker.timer === undefined) return false;
    clearTimeout(tracker.timer);
    tracker.timer = undefined;
    return true;
  }

  function commitTracker(tracker: WindowTracker): void {
    if (tracker.retired) return;
    const captured = captureTracker(tracker);
    if (!captured) return;
    if (setStoredPlacement(tracker.getProfileSlug(), tracker.tileKey, captured)) {
      enqueueWrite();
    }
  }

  function scheduleTracker(tracker: WindowTracker): void {
    if (tracker.retired) return;
    clearTrackerTimer(tracker);
    if (debounceMs <= 0) {
      commitTracker(tracker);
      return;
    }
    tracker.timer = setTimeout(() => {
      tracker.timer = undefined;
      commitTracker(tracker);
    }, debounceMs);
    tracker.timer.unref?.();
  }

  function attachTracker(
    window: ManagedWindow,
    tileKey: string,
    getProfileSlug: () => string,
    restored: ClampedPlacement | null,
  ): AttachedWindowPlacement {
    const initialNormal = restored ? {...restored.bounds} : readWindowNormalBounds(window);
    const tracker: WindowTracker = {
      window,
      tileKey,
      getProfileSlug,
      lastNormalBounds: initialNormal,
      maximized: restored ? restored.maximized : (!window.isDestroyed() && window.isMaximized()),
      pendingPlacement: undefined,
      suppressDepth: 0,
      userModified: false,
      timer: undefined,
      closed: false,
      retired: false,
    };
    openTrackers.add(tracker);

    if (restored) {
      applyPlacementToWindow(window, restored, tracker);
    }

    const onMoveOrResize = () => {
      if (tracker.closed || tracker.retired || tracker.suppressDepth > 0 || window.isDestroyed()) return;
      if (tracker.pendingPlacement && !window.isVisible()) return;
      if (window.isMaximized() || window.isMinimized() || window.isFullScreen()) return;
      const previous = tracker.lastNormalBounds;
      const next = captureTracker(tracker);
      if (!next || (previous && boundsEqual(previous, next.bounds))) return;
      tracker.userModified = true;
      scheduleTracker(tracker);
    };
    const onMaximize = () => {
      if (tracker.closed || tracker.retired || tracker.suppressDepth > 0 || window.isDestroyed()) return;
      tracker.pendingPlacement = undefined;
      tracker.userModified = true;
      tracker.maximized = true;
      clearTrackerTimer(tracker);
      commitTracker(tracker);
    };
    const onUnmaximize = () => {
      if (tracker.closed || tracker.retired || tracker.suppressDepth > 0 || window.isDestroyed()) return;
      tracker.pendingPlacement = undefined;
      tracker.userModified = true;
      tracker.maximized = false;
      clearTrackerTimer(tracker);
      commitTracker(tracker);
    };
    const onShow = () => {
      if (tracker.closed || tracker.retired || window.isDestroyed()) return;
      const deferred = tracker.pendingPlacement;
      if (!deferred || !window.isVisible()) return;
      tracker.pendingPlacement = undefined;
      applyPlacementToWindow(window, deferred, tracker);
      tracker.lastNormalBounds = {...deferred.bounds};
      tracker.maximized = deferred.maximized;
    };
    const onHideOrClose = () => {
      if (tracker.closed || tracker.retired || window.isDestroyed()) return;
      clearTrackerTimer(tracker);
      commitTracker(tracker);
    };
    const onClosed = () => {
      tracker.closed = true;
      tracker.pendingPlacement = undefined;
      clearTrackerTimer(tracker);
      openTrackers.delete(tracker);
      if (mainTracker === tracker) mainTracker = undefined;
    };

    window.on('move', onMoveOrResize);
    window.on('resize', onMoveOrResize);
    window.on('maximize', onMaximize);
    window.on('unmaximize', onUnmaximize);
    window.on('show', onShow);
    window.on('hide', onHideOrClose);
    window.on('close', onHideOrClose);
    window.on('closed', onClosed);

    if (tileKey === MAIN_WINDOW_TILE_KEY) {
      mainTracker = tracker;
    }

    return {
      hasSavedOrModified: () =>
        !tracker.retired && (tracker.userModified || getStoredPlacement(tileKey, getProfileSlug()) !== undefined),
    };
  }

  return {
    async load(): Promise<void> {
      store = await readPlacementFile(filePath, warn);
    },
    activeProfileSlug(): string {
      return activeSlug;
    },
    hasSavedPlacement(tileKey: string, profileSlug = activeSlug): boolean {
      return getStoredPlacement(tileKey, profileSlug) !== undefined;
    },
    getSavedPlacement(tileKey: string, profileSlug = activeSlug): WindowPlacement | undefined {
      const saved = getStoredPlacement(tileKey, profileSlug);
      return saved ? {bounds: {...saved.bounds}, maximized: saved.maximized} : undefined;
    },
    getRestoredPlacement(
      tileKey: string,
      minimum: WindowMinimumSize,
      profileSlug = activeSlug,
    ): ClampedPlacement | null {
      const saved = getStoredPlacement(tileKey, profileSlug);
      if (!saved) return null;
      return clampWindowPlacement(saved, options.screen, minimum, platform);
    },
    attachMainWindow(window: ManagedWindow, restored: ClampedPlacement | null): AttachedWindowPlacement {
      return attachTracker(window, MAIN_WINDOW_TILE_KEY, () => activeSlug, restored);
    },
    attachTileWindow(
      window: ManagedWindow,
      tileKey: string,
      ownerProfileSlug: string,
      restored: ClampedPlacement | null,
    ): AttachedWindowPlacement {
      const pinnedSlug = stableProfileSlug(ownerProfileSlug) ?? activeSlug;
      return attachTracker(window, tileKey, () => pinnedSlug, restored);
    },
    prepareProfileSwitch(): void {
      if (!mainTracker || mainTracker.closed || mainTracker.retired || mainTracker.window.isDestroyed()) return;
      const hadTimer = clearTrackerTimer(mainTracker);
      const currentSlug = mainTracker.getProfileSlug();
      if (mainTracker.userModified || hadTimer || getStoredPlacement(MAIN_WINDOW_TILE_KEY, currentSlug) !== undefined) {
        commitTracker(mainTracker);
      }
    },
    completeProfileSwitch(rawNextSlug: unknown, mainMinimum: WindowMinimumSize): boolean {
      const nextSlug = stableProfileSlug(rawNextSlug);
      if (!nextSlug || nextSlug === activeSlug) return false;
      if (mainTracker) clearTrackerTimer(mainTracker);
      activeSlug = nextSlug;
      if (mainTracker && !mainTracker.closed && !mainTracker.retired && !mainTracker.window.isDestroyed()) {
        mainTracker.userModified = false;
        mainTracker.pendingPlacement = undefined;
        const restored = this.getRestoredPlacement(MAIN_WINDOW_TILE_KEY, mainMinimum, nextSlug);
        if (restored) {
          applyPlacementToWindow(mainTracker.window, restored, mainTracker);
          mainTracker.lastNormalBounds = {...restored.bounds};
          mainTracker.maximized = restored.maximized;
        } else {
          mainTracker.lastNormalBounds = readWindowNormalBounds(mainTracker.window);
          mainTracker.maximized = mainTracker.window.isMaximized();
        }
      }
      return true;
    },
    syncProfileSlug(rawNextSlug: unknown, mainMinimum: WindowMinimumSize): boolean {
      const nextSlug = stableProfileSlug(rawNextSlug);
      if (!nextSlug || nextSlug === activeSlug) return false;
      this.prepareProfileSwitch();
      return this.completeProfileSwitch(nextSlug, mainMinimum);
    },
    deleteProfile(rawSlug: unknown): boolean {
      const slug = stableProfileSlug(rawSlug);
      if (!slug || slug === activeSlug) return false;
      let retiredAny = false;
      for (const tracker of [...openTrackers]) {
        if (tracker.tileKey !== MAIN_WINDOW_TILE_KEY && tracker.getProfileSlug() === slug) {
          tracker.retired = true;
          tracker.pendingPlacement = undefined;
          clearTrackerTimer(tracker);
          openTrackers.delete(tracker);
          retiredAny = true;
        }
      }
      const deleted = store.delete(slug);
      if (deleted) enqueueWrite();
      return deleted || retiredAny;
    },
    captureOpenWindows(): void {
      for (const tracker of openTrackers) {
        clearTrackerTimer(tracker);
        commitTracker(tracker);
      }
    },
    async flush(): Promise<void> {
      for (const tracker of openTrackers) {
        if (clearTrackerTimer(tracker)) {
          commitTracker(tracker);
        }
      }
      await writeQueue;
    },
  };
}

export type WindowPlacementController = ReturnType<typeof createWindowPlacement>;
