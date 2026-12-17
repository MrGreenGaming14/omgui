import {MAIN_WINDOW_TILE_KEY} from '../shared/window';
import {parseStoredTileKey, tilePlacementKey} from '../composition/tilePlacement';
import assert from 'node:assert/strict';
import {mkdtemp, readdir, readFile, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {
  clampWindowPlacement,
  createWindowPlacement,
  DETACHED_WINDOW_MIN_SIZE,
  MAIN_WINDOW_MIN_SIZE,
  MAX_WINDOW_PLACEMENT_BYTES,
  parseWindowPlacementStore,
  platformMinimumSize,
  stableProfileSlug,
  WINDOW_PLACEMENT_FILE,
  writePlacementFile,
  type DisplayWorkArea,
  type ManagedWindow,
  type PlacementScreen,
  type WindowBounds,
  type WindowPlacementEvent,
} from './window-placement';

function makeScreen(displays: readonly DisplayWorkArea[], primaryIndex = 0): PlacementScreen {
  return {
    getAllDisplays: () => displays,
    getPrimaryDisplay: () => displays[primaryIndex] ?? displays[0],
    getDisplayMatching: (rect) => {
      let best = displays[primaryIndex] ?? displays[0];
      let bestDist = Number.POSITIVE_INFINITY;
      const cx = rect.x + rect.width / 2;
      const cy = rect.y + rect.height / 2;
      for (const display of displays) {
        const w = display.workArea;
        const dx = cx - (w.x + w.width / 2);
        const dy = cy - (w.y + w.height / 2);
        const dist = dx * dx + dy * dy;
        if (dist < bestDist) {
          bestDist = dist;
          best = display;
        }
      }
      return best;
    },
  };
}

class FakeWindow implements ManagedWindow {
  bounds: WindowBounds;
  normalBounds: WindowBounds;
  minWidth: number;
  minHeight: number;
  maximized: boolean;
  minimized = false;
  fullScreen = false;
  destroyed = false;
  visible = true;
  sameNormalWhenMaximized = false;
  readonly calls: string[] = [];
  private readonly listeners = new Map<WindowPlacementEvent, Set<() => void>>();

  constructor(
    initialBounds: WindowBounds = {x: 100, y: 100, width: 1200, height: 800},
    options: {minWidth?: number; minHeight?: number; maximized?: boolean; visible?: boolean} = {},
  ) {
    this.bounds = {...initialBounds};
    this.normalBounds = {...initialBounds};
    this.minWidth = options.minWidth ?? 360;
    this.minHeight = options.minHeight ?? 280;
    this.maximized = options.maximized ?? false;
    this.visible = options.visible ?? true;
  }

  isDestroyed() { return this.destroyed; }
  isVisible() { return this.visible; }
  isMaximized() { return this.maximized; }
  isMinimized() { return this.minimized; }
  isFullScreen() { return this.fullScreen; }
  getBounds() { return {...this.bounds}; }
  getNormalBounds() {
    return this.maximized && this.sameNormalWhenMaximized ? {...this.bounds} : {...this.normalBounds};
  }

  setBounds(next: WindowBounds) {
    this.calls.push(`setBounds:${next.x},${next.y},${next.width},${next.height}`);
    const width = Math.max(this.minWidth, next.width);
    const height = Math.max(this.minHeight, next.height);
    this.bounds = {x: next.x, y: next.y, width, height};
    if (!this.maximized && !this.minimized && !this.fullScreen) {
      this.normalBounds = {...this.bounds};
    }
    this.emit('move');
    this.emit('resize');
  }

  setMinimumSize(width: number, height: number) {
    this.calls.push(`setMinimumSize:${width},${height}`);
    this.minWidth = width;
    this.minHeight = height;
  }

  maximize() {
    this.calls.push('maximize');
    this.visible = true;
    this.maximized = true;
    this.bounds = {x: 0, y: 0, width: 1920, height: 1040};
    this.emit('resize');
    this.emit('maximize');
  }

  unmaximize() {
    this.calls.push('unmaximize');
    this.visible = true;
    this.maximized = false;
    this.bounds = {...this.normalBounds};
    this.emit('unmaximize');
    this.emit('resize');
  }

  on(event: WindowPlacementEvent, listener: () => void) {
    let set = this.listeners.get(event);
    if (!set) this.listeners.set(event, set = new Set());
    set.add(listener);
    return this;
  }

  emit(event: WindowPlacementEvent) {
    for (const listener of this.listeners.get(event) ?? []) {
      listener();
    }
  }

  userMoveResize(next: WindowBounds) {
    this.bounds = {...next};
    if (!this.maximized && !this.minimized && !this.fullScreen) {
      this.normalBounds = {...next};
    }
    this.emit('move');
    this.emit('resize');
  }

  userMaximize(maxBounds: WindowBounds = {x: 0, y: 0, width: 1920, height: 1040}) {
    this.maximized = true;
    this.bounds = {...maxBounds};
    this.emit('resize');
    this.emit('maximize');
  }

  userUnmaximize() {
    this.maximized = false;
    this.bounds = {...this.normalBounds};
    this.emit('unmaximize');
    this.emit('resize');
  }

  userMinimize() {
    this.minimized = true;
    this.bounds = {x: -32000, y: -32000, width: 160, height: 28};
  }

  userHide() {
    this.visible = false;
    this.emit('hide');
  }

  userShow() {
    this.visible = true;
    this.emit('show');
  }

  userClose() {
    this.emit('close');
    this.destroyed = true;
    this.emit('closed');
  }
}

async function withTempDir(run: (dir: string) => Promise<void>) {
  const dir = await mkdtemp(join(tmpdir(), 'omgui-window-placement-'));
  try {
    await run(dir);
  } finally {
    await rm(dir, {recursive: true, force: true});
  }
}

test('stable profile slugs and tile placement keys validate and normalize user tile instances', () => {
  assert.equal(stableProfileSlug('default'), 'default');
  assert.equal(stableProfileSlug('work-2'), 'work-2');
  for (const bad of ['', 'Work', '../escape', 'con', 'nul', 'com1', '__proto__', 'a_b', 123, null]) {
    assert.equal(stableProfileSlug(bad), null);
  }

  assert.equal(tilePlacementKey('terminal'), 'tile:terminal');
  assert.equal(tilePlacementKey('jam.board'), 'tile:jam.board');
  const firstUuid = 'user:custom-tile:11111111-1111-4111-8111-111111111111';
  const secondUuid = 'user:custom-tile:22222222-2222-4222-8222-222222222222';
  assert.equal(tilePlacementKey(firstUuid), firstUuid);
  assert.equal(tilePlacementKey(secondUuid), secondUuid);
  assert.notEqual(tilePlacementKey(firstUuid), tilePlacementKey(secondUuid));

  assert.equal(parseStoredTileKey(MAIN_WINDOW_TILE_KEY), MAIN_WINDOW_TILE_KEY);
  assert.equal(parseStoredTileKey('tile:notes'), 'tile:notes');
  assert.equal(parseStoredTileKey(firstUuid), firstUuid);
  assert.equal(parseStoredTileKey('user:custom-tile'), null);
  assert.equal(parseStoredTileKey('tile:not-a-tile'), null);
  assert.equal(parseStoredTileKey('user:con'), null);
  assert.equal(parseStoredTileKey('unknown'), null);
});

test('clampWindowPlacement preserves negative-origin displays and clamps partial overhang to negative workArea edges', () => {
  const primary: DisplayWorkArea = {workArea: {x: 0, y: 0, width: 1920, height: 1040}};
  const leftMonitor: DisplayWorkArea = {workArea: {x: -1920, y: 40, width: 1920, height: 1000}};
  const topMonitor: DisplayWorkArea = {workArea: {x: 0, y: -1080, width: 1920, height: 1040}};
  const screen = makeScreen([primary, leftMonitor, topMonitor]);

  const onLeft = clampWindowPlacement(
    {bounds: {x: -1500, y: 120, width: 1000, height: 700}, maximized: false},
    screen,
    MAIN_WINDOW_MIN_SIZE,
  );
  assert.deepEqual(onLeft, {
    bounds: {x: -1500, y: 120, width: 1000, height: 700},
    maximized: false,
    minWidth: 360,
    minHeight: 280,
  });

  const overhangingLeft = clampWindowPlacement(
    {bounds: {x: -2100, y: 10, width: 1000, height: 700}, maximized: true},
    screen,
    MAIN_WINDOW_MIN_SIZE,
  );
  assert.deepEqual(overhangingLeft, {
    bounds: {x: -1920, y: 40, width: 1000, height: 700},
    maximized: true,
    minWidth: 360,
    minHeight: 280,
  });

  const onTop = clampWindowPlacement(
    {bounds: {x: 1200, y: -1200, width: 1000, height: 700}, maximized: false},
    screen,
    MAIN_WINDOW_MIN_SIZE,
  );
  assert.deepEqual(onTop, {
    bounds: {x: 920, y: -1080, width: 1000, height: 700},
    maximized: false,
    minWidth: 360,
    minHeight: 280,
  });
});

test('clampWindowPlacement handles disconnected displays, small displays, and platform minimum dimensions', () => {
  const primaryOnly = makeScreen([{workArea: {x: 0, y: 24, width: 1440, height: 876}}]);
  const fromDisconnectedRight = clampWindowPlacement(
    {bounds: {x: 2400, y: 100, width: 1100, height: 700}, maximized: false},
    primaryOnly,
    MAIN_WINDOW_MIN_SIZE,
  );
  assert.deepEqual(fromDisconnectedRight, {
    bounds: {x: 340, y: 100, width: 1100, height: 700},
    maximized: false,
    minWidth: 360,
    minHeight: 280,
  });

  const fromDisconnectedLeft = clampWindowPlacement(
    {bounds: {x: -2400, y: 0, width: 1100, height: 700}, maximized: true},
    primaryOnly,
    MAIN_WINDOW_MIN_SIZE,
  );
  assert.deepEqual(fromDisconnectedLeft, {
    bounds: {x: 0, y: 24, width: 1100, height: 700},
    maximized: true,
    minWidth: 360,
    minHeight: 280,
  });

  const smallDisplay = makeScreen([{workArea: {x: 0, y: 0, width: 800, height: 600}}]);
  const shrunkToSmall = clampWindowPlacement(
    {bounds: {x: 300, y: 200, width: 1440, height: 900}, maximized: false},
    smallDisplay,
    MAIN_WINDOW_MIN_SIZE,
  );
  assert.deepEqual(shrunkToSmall, {
    bounds: {x: 0, y: 0, width: 800, height: 600},
    maximized: false,
    minWidth: 360,
    minHeight: 280,
  });

  const tinyDisplay = makeScreen([{workArea: {x: 10, y: 20, width: 300, height: 200}}]);
  const shrunkToTiny = clampWindowPlacement(
    {bounds: {x: 50, y: 50, width: 620, height: 600}, maximized: false},
    tinyDisplay,
    MAIN_WINDOW_MIN_SIZE,
  );
  assert.deepEqual(shrunkToTiny, {
    bounds: {x: 10, y: 20, width: 300, height: 200},
    maximized: false,
    minWidth: 300,
    minHeight: 200,
  });

  const raisedToConfiguredMin = clampWindowPlacement(
    {bounds: {x: 1200, y: 800, width: 50, height: 30}, maximized: false},
    primaryOnly,
    MAIN_WINDOW_MIN_SIZE,
    'win32',
  );
  assert.deepEqual(raisedToConfiguredMin, {
    bounds: {x: 1080, y: 620, width: 360, height: 280},
    maximized: false,
    minWidth: 360,
    minHeight: 280,
  });

  assert.deepEqual(platformMinimumSize({minWidth: 10, minHeight: 10}, 'win32'), {minWidth: 136, minHeight: 39});
  assert.deepEqual(platformMinimumSize({minWidth: 10, minHeight: 10}, 'darwin'), {minWidth: 120, minHeight: 48});
  assert.deepEqual(platformMinimumSize({minWidth: 10, minHeight: 10}, 'linux'), {minWidth: 120, minHeight: 48});

  const hugeCorrupt = clampWindowPlacement(
    {bounds: {x: 1e308, y: -1e308, width: 1e308, height: 1e20}, maximized: false},
    primaryOnly,
    MAIN_WINDOW_MIN_SIZE,
  );
  assert.deepEqual(hugeCorrupt, {
    bounds: {x: 0, y: 24, width: 1440, height: 876},
    maximized: false,
    minWidth: 360,
    minHeight: 280,
  });
});

test('restoring clamped normal bounds sets minimum size and normal bounds before maximizing', async () => {
  await withTempDir(async dir => {
    const screen = makeScreen([{workArea: {x: 0, y: 0, width: 1920, height: 1040}}]);
    await writeFile(join(dir, WINDOW_PLACEMENT_FILE), JSON.stringify({
      version: 1,
      profiles: {
        default: {
          main: {bounds: {x: 2400, y: 120, width: 1100, height: 700}, maximized: true},
        },
      },
    }));

    const controller = createWindowPlacement({parseStoredTileKey, dataDir: dir, screen, debounceMs: 0});
    await controller.load();

    const restored = controller.getRestoredPlacement(MAIN_WINDOW_TILE_KEY, MAIN_WINDOW_MIN_SIZE);
    assert.deepEqual(restored, {
      bounds: {x: 820, y: 120, width: 1100, height: 700},
      maximized: true,
      minWidth: 360,
      minHeight: 280,
    });

    const win = new FakeWindow();
    const attached = controller.attachMainWindow(win, restored);
    assert.equal(attached.hasSavedOrModified(), true);
    assert.deepEqual(win.calls, [
      'setMinimumSize:360,280',
      'setBounds:820,120,1100,700',
      'maximize',
    ]);
    assert.deepEqual(win.normalBounds, {x: 820, y: 120, width: 1100, height: 700});
    assert.equal(win.isMaximized(), true);
  });
});

test('persists normal bounds across maximize, minimize, unmaximize, and detached user tiles without reopening tiles', async () => {
  await withTempDir(async dir => {
    const screen = makeScreen([{workArea: {x: 0, y: 0, width: 1920, height: 1040}}]);
    const first = createWindowPlacement({parseStoredTileKey, dataDir: dir, screen, debounceMs: 0});
    await first.load();

    const mainWin = new FakeWindow({x: 140, y: 90, width: 1120, height: 760});
    mainWin.sameNormalWhenMaximized = true;
    const mainAttached = first.attachMainWindow(mainWin, null);
    assert.equal(mainAttached.hasSavedOrModified(), false);

    mainWin.userMoveResize({x: 220, y: 130, width: 1080, height: 720});
    assert.equal(mainAttached.hasSavedOrModified(), true);
    mainWin.userMaximize();
    mainWin.userMinimize();
    mainWin.userClose();

    const firstInstanceKey = tilePlacementKey('user:stats-widget:11111111-1111-4111-8111-111111111111')!;
    const secondInstanceKey = tilePlacementKey('user:stats-widget:99999999-9999-4999-8999-999999999999')!;
    const firstTileWin = new FakeWindow({x: 60, y: 70, width: 620, height: 600}, DETACHED_WINDOW_MIN_SIZE);
    first.attachTileWindow(firstTileWin, firstInstanceKey, 'default', null);
    firstTileWin.userMoveResize({x: 420, y: 180, width: 700, height: 540});
    firstTileWin.userMaximize();
    firstTileWin.userUnmaximize();
    firstTileWin.userClose();

    const secondTileWin = new FakeWindow({x: 60, y: 70, width: 620, height: 600}, DETACHED_WINDOW_MIN_SIZE);
    first.attachTileWindow(secondTileWin, secondInstanceKey, 'default', null);
    secondTileWin.userMoveResize({x: 900, y: 260, width: 520, height: 420});
    secondTileWin.userMaximize();
    secondTileWin.userClose();

    await first.flush();

    const files = await readdir(dir);
    assert.deepEqual(files, [WINDOW_PLACEMENT_FILE]);

    const second = createWindowPlacement({parseStoredTileKey, dataDir: dir, screen, debounceMs: 0});
    await second.load();

    assert.deepEqual(second.getRestoredPlacement(MAIN_WINDOW_TILE_KEY, MAIN_WINDOW_MIN_SIZE), {
      bounds: {x: 220, y: 130, width: 1080, height: 720},
      maximized: true,
      minWidth: 360,
      minHeight: 280,
    });

    assert.deepEqual(second.getRestoredPlacement(firstInstanceKey, DETACHED_WINDOW_MIN_SIZE), {
      bounds: {x: 420, y: 180, width: 700, height: 540},
      maximized: false,
      minWidth: 320,
      minHeight: 240,
    });

    assert.deepEqual(second.getRestoredPlacement(secondInstanceKey, DETACHED_WINDOW_MIN_SIZE), {
      bounds: {x: 900, y: 260, width: 520, height: 420},
      maximized: true,
      minWidth: 320,
      minHeight: 240,
    });
  });
});

test('keeps profile switches isolated, cancels stale debounced writes, and cleans deleted profiles', async () => {
  await withTempDir(async dir => {
    const screen = makeScreen([{workArea: {x: 0, y: 0, width: 1920, height: 1040}}]);
    await writeFile(join(dir, WINDOW_PLACEMENT_FILE), JSON.stringify({
      version: 1,
      profiles: {
        work: {
          main: {bounds: {x: 500, y: 140, width: 960, height: 640}, maximized: false},
          'tile:terminal': {bounds: {x: 300, y: 200, width: 700, height: 500}, maximized: false},
        },
      },
    }));

    const controller = createWindowPlacement({parseStoredTileKey, dataDir: dir, screen, initialProfileSlug: 'default', debounceMs: 500});
    await controller.load();

    const mainWin = new FakeWindow({x: 100, y: 100, width: 1200, height: 800});
    controller.attachMainWindow(mainWin, null);
    mainWin.userMoveResize({x: 160, y: 110, width: 1240, height: 820});
    mainWin.userMaximize();

    const detachedDefault = new FakeWindow({x: 40, y: 40, width: 620, height: 600}, DETACHED_WINDOW_MIN_SIZE);
    controller.attachTileWindow(detachedDefault, 'tile:terminal', 'default', null);
    detachedDefault.userMoveResize({x: 80, y: 90, width: 640, height: 580});

    controller.prepareProfileSwitch();
    assert.equal(controller.completeProfileSwitch('work', MAIN_WINDOW_MIN_SIZE), true);
    assert.equal(controller.activeProfileSlug(), 'work');
    assert.equal(mainWin.isMaximized(), false);
    assert.deepEqual(mainWin.getBounds(), {x: 500, y: 140, width: 960, height: 640});

    detachedDefault.userClose();

    assert.deepEqual(controller.getSavedPlacement('tile:terminal', 'default'), {
      bounds: {x: 80, y: 90, width: 640, height: 580},
      maximized: false,
    });
    assert.deepEqual(controller.getSavedPlacement('tile:terminal', 'work'), {
      bounds: {x: 300, y: 200, width: 700, height: 500},
      maximized: false,
    });

    controller.prepareProfileSwitch();
    assert.equal(controller.completeProfileSwitch('fresh', MAIN_WINDOW_MIN_SIZE), true);
    assert.equal(controller.hasSavedPlacement(MAIN_WINDOW_TILE_KEY, 'fresh'), false);

    controller.prepareProfileSwitch();
    assert.equal(controller.completeProfileSwitch('default', MAIN_WINDOW_MIN_SIZE), true);
    assert.equal(controller.hasSavedPlacement(MAIN_WINDOW_TILE_KEY, 'fresh'), false);
    assert.equal(mainWin.isMaximized(), true);
    assert.deepEqual(mainWin.normalBounds, {x: 160, y: 110, width: 1240, height: 820});

    assert.equal(controller.deleteProfile('default'), false);
    assert.equal(controller.deleteProfile('work'), true);
    assert.equal(controller.hasSavedPlacement(MAIN_WINDOW_TILE_KEY, 'work'), false);

    await controller.flush();
    const persisted = JSON.parse(await readFile(join(dir, WINDOW_PLACEMENT_FILE), 'utf8'));
    assert.equal(persisted.profiles.work, undefined);
    assert.equal(persisted.profiles.fresh, undefined);
    assert.deepEqual(persisted.profiles.default.main, {
      bounds: {x: 160, y: 110, width: 1240, height: 820},
      maximized: true,
    });
  });
});

test('missing and corrupt placement files are handled safely without discarding valid sibling entries', async () => {
  await withTempDir(async dir => {
    const warnings: string[] = [];
    const screen = makeScreen([{workArea: {x: 0, y: 0, width: 1920, height: 1040}}]);
    const filePath = join(dir, WINDOW_PLACEMENT_FILE);

    const missing = createWindowPlacement({parseStoredTileKey, dataDir: dir, screen, warn: msg => warnings.push(msg)});
    await missing.load();
    assert.equal(missing.hasSavedPlacement(MAIN_WINDOW_TILE_KEY), false);
    assert.equal(warnings.length, 0);

    for (const badContent of [
      Buffer.from(''),
      Buffer.from('{not-json'),
      Buffer.from([0xff, 0xfe]),
      Buffer.from('[]'),
      Buffer.from(JSON.stringify({version: 2, profiles: {}})),
      Buffer.alloc(MAX_WINDOW_PLACEMENT_BYTES + 1, 0x20),
    ]) {
      await writeFile(filePath, badContent);
      const loader = createWindowPlacement({parseStoredTileKey, dataDir: dir, screen, warn: msg => warnings.push(msg)});
      await loader.load();
      assert.equal(loader.hasSavedPlacement(MAIN_WINDOW_TILE_KEY), false);
    }

    const partial = parseWindowPlacementStore(JSON.parse(
      `{"version":1,"profiles":{` +
      `"../evil":{"main":{"bounds":{"x":0,"y":0,"width":500,"height":400},"maximized":false}},` +
      `"con":{"main":{"bounds":{"x":0,"y":0,"width":500,"height":400},"maximized":false}},` +
      `"__proto__":{"main":{"bounds":{"x":0,"y":0,"width":500,"height":400},"maximized":false}},` +
      `"default":{` +
      `"main":{"bounds":{"x":120.4,"y":80.6,"width":1000,"height":700},"maximized":false},` +
      `"tile:notes":{"bounds":{"x":1e20,"y":-1e20,"width":1e20,"height":400},"maximized":false},` +
      `"tile:terminal":{"bounds":{"x":0,"y":0,"width":-50,"height":400},"maximized":false},` +
      `"tile:files":{"bounds":{"x":"10","y":0,"width":500,"height":400},"maximized":false},` +
      `"bad-key":{"bounds":{"x":0,"y":0,"width":500,"height":400},"maximized":false},` +
      `"tile:diff":{"bounds":{"x":10,"y":20,"width":500,"height":400},"maximized":true,"extra":1}` +
      `}}}`,
    ), parseStoredTileKey);

    assert.deepEqual([...partial.keys()], ['default']);
    assert.deepEqual([...partial.get('default')!.keys()], ['main', 'tile:notes']);
    assert.deepEqual(partial.get('default')!.get('main'), {
      bounds: {x: 120, y: 81, width: 1000, height: 700},
      maximized: false,
    });
    assert.deepEqual(partial.get('default')!.get('tile:notes'), {
      bounds: {x: 2_147_483_647, y: -2_147_483_648, width: 2_147_483_647, height: 400},
      maximized: false,
    });
    assert.deepEqual(
      clampWindowPlacement(partial.get('default')!.get('tile:notes')!, screen, DETACHED_WINDOW_MIN_SIZE),
      {
        bounds: {x: 0, y: 0, width: 1920, height: 400},
        maximized: false,
        minWidth: 320,
        minHeight: 240,
      },
    );
  });
});

test('deleteProfile retires detached trackers pinned to the deleted profile so closing them never recreates records', async () => {
  await withTempDir(async dir => {
    const screen = makeScreen([{workArea: {x: 0, y: 0, width: 1920, height: 1040}}]);
    const controller = createWindowPlacement({parseStoredTileKey, dataDir: dir, screen, initialProfileSlug: 'work', debounceMs: 500});
    await controller.load();

    const mainWin = new FakeWindow({x: 100, y: 100, width: 1200, height: 800});
    controller.attachMainWindow(mainWin, null);

    const tileA = new FakeWindow({x: 50, y: 60, width: 620, height: 600}, DETACHED_WINDOW_MIN_SIZE);
    const tileAttachedA = controller.attachTileWindow(tileA, 'tile:terminal', 'work', null);
    tileA.userMoveResize({x: 200, y: 150, width: 700, height: 520});

    const tileB = new FakeWindow({x: 90, y: 90, width: 620, height: 600}, DETACHED_WINDOW_MIN_SIZE);
    controller.attachTileWindow(tileB, 'tile:notes', 'work', null);

    controller.prepareProfileSwitch();
    assert.equal(controller.completeProfileSwitch('default', MAIN_WINDOW_MIN_SIZE), true);

    assert.equal(controller.deleteProfile('work'), true);
    assert.equal(tileAttachedA.hasSavedOrModified(), false);

    tileA.userMoveResize({x: 260, y: 190, width: 740, height: 560});
    tileA.userMaximize();
    tileA.userClose();
    tileB.userMoveResize({x: 300, y: 200, width: 680, height: 500});
    tileB.userClose();
    controller.captureOpenWindows();
    await controller.flush();

    assert.equal(controller.hasSavedPlacement('tile:terminal', 'work'), false);
    assert.equal(controller.hasSavedPlacement('tile:notes', 'work'), false);
    assert.equal(controller.hasSavedPlacement(MAIN_WINDOW_TILE_KEY, 'work'), false);

    const reloaded = createWindowPlacement({parseStoredTileKey, dataDir: dir, screen, initialProfileSlug: 'work', debounceMs: 0});
    await reloaded.load();
    assert.equal(reloaded.hasSavedPlacement('tile:terminal', 'work'), false);
    assert.equal(reloaded.hasSavedPlacement('tile:notes', 'work'), false);
    assert.equal(reloaded.hasSavedPlacement(MAIN_WINDOW_TILE_KEY, 'work'), false);
  });
});

test('switching to maximized placement while hidden defers native maximize until show without leaking bounds', async () => {
  await withTempDir(async dir => {
    const screen = makeScreen([{workArea: {x: 0, y: 0, width: 1920, height: 1040}}]);
    await writeFile(join(dir, WINDOW_PLACEMENT_FILE), JSON.stringify({
      version: 1,
      profiles: {
        work: {
          main: {bounds: {x: 420, y: 140, width: 960, height: 640}, maximized: true},
        },
        other: {
          main: {bounds: {x: 260, y: 120, width: 880, height: 620}, maximized: true},
        },
      },
    }));

    const controller = createWindowPlacement({parseStoredTileKey, dataDir: dir, screen, initialProfileSlug: 'default', debounceMs: 0});
    await controller.load();

    const mainWin = new FakeWindow({x: 120, y: 80, width: 1000, height: 700});
    controller.attachMainWindow(mainWin, null);
    mainWin.userMoveResize({x: 140, y: 90, width: 1020, height: 710});

    controller.prepareProfileSwitch();
    mainWin.userHide();
    assert.equal(mainWin.isVisible(), false);

    assert.equal(controller.completeProfileSwitch('work', MAIN_WINDOW_MIN_SIZE), true);
    assert.equal(mainWin.isVisible(), false);
    assert.equal(mainWin.isMaximized(), false);

    controller.captureOpenWindows();
    await controller.flush();
    assert.deepEqual(controller.getSavedPlacement(MAIN_WINDOW_TILE_KEY, 'work'), {
      bounds: {x: 420, y: 140, width: 960, height: 640},
      maximized: true,
    });

    mainWin.userShow();
    assert.equal(mainWin.isVisible(), true);
    assert.equal(mainWin.isMaximized(), true);
    assert.deepEqual(mainWin.normalBounds, {x: 420, y: 140, width: 960, height: 640});

    controller.prepareProfileSwitch();
    mainWin.userHide();
    assert.equal(mainWin.isVisible(), false);
    assert.equal(controller.completeProfileSwitch('other', MAIN_WINDOW_MIN_SIZE), true);
    assert.equal(mainWin.isVisible(), false);
    controller.captureOpenWindows();
    assert.deepEqual(controller.getSavedPlacement(MAIN_WINDOW_TILE_KEY, 'other'), {
      bounds: {x: 260, y: 120, width: 880, height: 620},
      maximized: true,
    });

    mainWin.userShow();
    assert.equal(mainWin.isMaximized(), true);
    assert.deepEqual(mainWin.normalBounds, {x: 260, y: 120, width: 880, height: 620});
  });
});

test('bounded writer never replaces a good store with oversized unreadable data', async () => {
  await withTempDir(async dir => {
    const screen = makeScreen([{workArea: {x: 0, y: 0, width: 1920, height: 1040}}]);
    const filePath = join(dir, WINDOW_PLACEMENT_FILE);

    const goodData = {
      version: 1 as const,
      profiles: {
        default: {
          main: {bounds: {x: 150, y: 110, width: 1100, height: 720}, maximized: false},
        },
      },
    };
    await writePlacementFile(dir, filePath, goodData);

    const oversizedWindows: Record<string, {bounds: WindowBounds; maximized: boolean}> = {};
    for (let i = 0; i < 1_700; i++) {
      const suffix = String(i).padStart(12, '0');
      oversizedWindows[`user:widget:00000000-0000-4000-8000-${suffix}`] = {
        bounds: {x: 100, y: 100, width: 620, height: 600},
        maximized: false,
      };
    }
    await assert.rejects(
      writePlacementFile(dir, filePath, {version: 1, profiles: {default: oversizedWindows}}),
      RangeError,
    );
    assert.deepEqual(JSON.parse(await readFile(filePath, 'utf8')), goodData);
    assert.deepEqual(await readdir(dir), [WINDOW_PLACEMENT_FILE]);

    const testByteLimit = 1_024;
    const controller = createWindowPlacement({
      parseStoredTileKey,
      dataDir: dir,
      screen,
      initialProfileSlug: 'default',
      debounceMs: 0,
      maxBytes: testByteLimit,
    });
    await controller.load();
    const mainWin = new FakeWindow({x: 150, y: 110, width: 1100, height: 720});
    controller.attachMainWindow(mainWin, controller.getRestoredPlacement(MAIN_WINDOW_TILE_KEY, MAIN_WINDOW_MIN_SIZE));

    for (let i = 0; i < 15; i++) {
      const suffix = String(i).padStart(12, '0');
      const key = tilePlacementKey(`user:widget:00000000-0000-4000-8000-${suffix}`)!;
      const tile = new FakeWindow({x: 200, y: 140, width: 620, height: 600}, DETACHED_WINDOW_MIN_SIZE);
      controller.attachTileWindow(tile, key, 'overflow-profile', null);
      tile.userMoveResize({x: 220, y: 150, width: 640, height: 610});
      tile.userClose();
    }
    await controller.flush();

    const writtenBytes = await readFile(filePath);
    assert.ok(writtenBytes.byteLength > 0 && writtenBytes.byteLength <= testByteLimit);

    const reloaded = createWindowPlacement({parseStoredTileKey, dataDir: dir, screen, initialProfileSlug: 'default', debounceMs: 0});
    await reloaded.load();
    assert.deepEqual(reloaded.getRestoredPlacement(MAIN_WINDOW_TILE_KEY, MAIN_WINDOW_MIN_SIZE), {
      bounds: {x: 150, y: 110, width: 1100, height: 720},
      maximized: false,
      minWidth: 360,
      minHeight: 280,
    });
    const newestOverflowKey = tilePlacementKey('user:widget:00000000-0000-4000-8000-000000000014')!;
    assert.equal(reloaded.hasSavedPlacement(newestOverflowKey, 'overflow-profile'), true);
    const oldestOverflowKey = tilePlacementKey('user:widget:00000000-0000-4000-8000-000000000000')!;
    assert.equal(reloaded.hasSavedPlacement(oldestOverflowKey, 'overflow-profile'), false);
  });
});
