import assert from 'node:assert/strict';
import test from 'node:test';
import type {BrowserWindow, Rectangle} from 'electron';
import type {DesktopHandle} from '../../../app/host/feature-host';
import type {ThemeSnapshot} from '../shared/theme';
import {registerTheme, type ThemeNative, type ThemeScreen} from './theme';

type Handler = (window: BrowserWindow, ...args: unknown[]) => Promise<unknown>;

function snapshotWithSizes(values: Record<string, string>, sources: Record<string, string>): ThemeSnapshot {
  return {
    schemaVersion: 1,
    revision: '1',
    active: 'custom',
    profileName: 'Default',
    variant: 'dark',
    choices: [],
    values: {'color.ground': '#111111', 'color.side': '#111111', 'color.text': '#eeeeee', ...values},
    recipes: {},
    sources,
    overrides: {},
    notices: [],
    assets: [],
  };
}

function fakeWindow(options: {
  width?: number;
  height?: number;
  minWidth?: number;
  minHeight?: number;
  maximized?: boolean;
} = {}) {
  let width = options.width ?? 1440;
  let height = options.height ?? 900;
  let minWidth = options.minWidth ?? 360;
  let minHeight = options.minHeight ?? 280;
  const maximized = options.maximized ?? false;
  const sizeCalls: Array<[number, number]> = [];
  const minCalls: Array<[number, number]> = [];
  const win = {
    isDestroyed: () => false,
    isMaximized: () => maximized,
    getBounds: (): Rectangle => ({x: 0, y: 0, width, height}),
    getSize: (): [number, number] => [width, height],
    getMinimumSize: (): [number, number] => [minWidth, minHeight],
    setMinimumSize: (w: number, h: number) => {
      minWidth = w;
      minHeight = h;
      minCalls.push([w, h]);
    },
    setSize: (w: number, h: number) => {
      width = w;
      height = h;
      sizeCalls.push([w, h]);
    },
    setBackgroundColor: () => {},
    setOpacity: () => {},
    setBackgroundMaterial: () => {},
    getNativeWindowHandle: () => Buffer.alloc(8),
    setTitleBarOverlay: () => {},
    once: () => win,
  };
  return {window: win as unknown as BrowserWindow, sizeCalls, minCalls, currentSize: () => [width, height] as const};
}

function setupThemeHost(snapshot: ThemeSnapshot, workArea = {width: 1920, height: 1040}) {
  const handlers = new Map<string, Handler>();
  const handle: DesktopHandle = (request, run) => {
    handlers.set(request.channel, async (sender, ...args) => run(sender, ...request.parse(args)));
  };
  const native: ThemeNative = {
    themeRead: async () => JSON.stringify(snapshot),
    themeEdit: async () => {},
    themeWindowCaption: () => {},
  };
  const screen: ThemeScreen = {
    getDisplayMatching: () => ({workAreaSize: workArea}),
  };
  const attach = registerTheme(handle, native, '/data', screen);
  const readTheme = (sender: BrowserWindow) => handlers.get('omgui:themeRead')!(sender, true);
  return {attach, readTheme};
}

test('applies first-run theme sizing when no saved placement exists', async () => {
  const snapshot = snapshotWithSizes(
    {'layout.main.width': '1180', 'layout.main.height': '760', 'layout.detach.width': '820', 'layout.detach.height': '640'},
    {'layout.main.width': 'Custom', 'layout.main.height': 'Custom', 'layout.detach.width': 'Custom', 'layout.detach.height': 'Custom'},
  );
  const {attach, readTheme} = setupThemeHost(snapshot);
  const main = fakeWindow({width: 1440, height: 900});
  const detached = fakeWindow({width: 620, height: 600});

  attach(main.window, false, {hasSavedPlacement: false});
  await readTheme(main.window);
  assert.deepEqual(main.sizeCalls, [[1180, 760]]);

  attach(detached.window, true, {hasSavedPlacement: false});
  assert.deepEqual(detached.sizeCalls, [[820, 640]]);
});

test('preserves saved placement and maximized windows without applying theme sizing over them', async () => {
  const snapshot = snapshotWithSizes(
    {'layout.main.width': '1180', 'layout.main.height': '760', 'layout.detach.width': '820', 'layout.detach.height': '640'},
    {'layout.main.width': 'Custom', 'layout.main.height': 'Custom', 'layout.detach.width': 'Custom', 'layout.detach.height': 'Custom'},
  );
  const {attach, readTheme} = setupThemeHost(snapshot);
  const savedMain = fakeWindow({width: 980, height: 700});
  const savedDetached = fakeWindow({width: 540, height: 480});
  const maximizedMain = fakeWindow({width: 1920, height: 1040, maximized: true});
  let userModifiedBeforeRead = false;
  const modifiedBeforeRead = fakeWindow({width: 1050, height: 730});

  attach(savedMain.window, false, {hasSavedPlacement: true});
  attach(maximizedMain.window, false, {hasSavedPlacement: false});
  attach(modifiedBeforeRead.window, false, {hasSavedPlacement: () => userModifiedBeforeRead});
  userModifiedBeforeRead = true;

  await readTheme(savedMain.window);
  assert.deepEqual(savedMain.sizeCalls, []);
  assert.deepEqual(savedMain.currentSize(), [980, 700]);
  assert.deepEqual(maximizedMain.sizeCalls, []);
  assert.deepEqual(modifiedBeforeRead.sizeCalls, []);

  attach(savedDetached.window, true, {hasSavedPlacement: () => true});
  assert.deepEqual(savedDetached.sizeCalls, []);
  assert.deepEqual(savedDetached.currentSize(), [540, 480]);
});
