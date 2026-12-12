import {screen, type BrowserWindow} from 'electron';
import {themeRequests, type ThemeSnapshot} from '../shared/theme';
import type {DesktopHandle} from './feature-host';
import {windowTheme, type WindowTheme} from './themeChrome';

export interface ThemeNative {
  themeRead(dataDir: string, dark: boolean, revision?: string): Promise<string>;
  themeEdit(dataDir: string, edit: string): Promise<void>;
  themeWindowCaption(handle: Buffer, bg: number | null, fg: number | null, border: number | null, dark: boolean): void;
}

export function registerTheme(handle: DesktopHandle, native: ThemeNative, dataDir: string) {
  // Don't retain a second potentially large copy of fonts and image data here.
  let chrome: WindowTheme | undefined;
  type WindowState = {detached: boolean; initialized: boolean; minWidth: number; minHeight: number};
  const windows = new Map<BrowserWindow, WindowState>();
  function paint(window: BrowserWindow, state: WindowState) {
    if (!chrome || window.isDestroyed()) return;
    const work = screen.getDisplayMatching(window.getBounds()).workAreaSize;
    window.setMinimumSize(Math.min(chrome.minWidth ?? state.minWidth, work.width), Math.min(chrome.minHeight ?? state.minHeight, work.height));
    if (!state.initialized) {
      state.initialized = true;
      const width = state.detached ? chrome.detachWidth : chrome.mainWidth, height = state.detached ? chrome.detachHeight : chrome.mainHeight;
      if (width || height) {
        const [w, h] = window.getSize();
        window.setSize(Math.min(width ?? w, work.width), Math.min(height ?? h, work.height));
      }
    }
    if (chrome.background) window.setBackgroundColor(chrome.background);
    if (process.platform !== 'linux') window.setOpacity(chrome.opacity);
    if (process.platform === 'win32') {
      window.setBackgroundMaterial(chrome.material);
      native.themeWindowCaption(window.getNativeWindowHandle(), chrome.bg, chrome.fg, chrome.border, chrome.darkCaption);
    }
  }
  function attach(window: BrowserWindow, detached: boolean) {
    const [minWidth, minHeight] = window.getMinimumSize();
    const state = {detached, initialized: false, minWidth, minHeight};
    windows.set(window, state);
    window.once('closed', () => windows.delete(window));
    paint(window, state);
  }
  handle(themeRequests.themeRead, async (mainWindow, dark, revision = undefined) => {
    const snapshot = JSON.parse(await native.themeRead(dataDir, dark, revision)) as ThemeSnapshot | null;
    if (snapshot !== null) {
      if (snapshot.schemaVersion !== 1) throw new Error('Unsupported theme snapshot version');
      chrome = windowTheme(snapshot);
      if (process.platform === 'linux' && !mainWindow.isDestroyed()) {
        mainWindow.setTitleBarOverlay({color: snapshot.values['color.side'], symbolColor: snapshot.values['color.text']});
      }
      if (process.platform !== 'win32' && chrome.material !== 'none' && snapshot.notices.length < 128) {
        snapshot.notices.push('Theme: System backdrop is not supported in this renderer');
      }
      for (const [window, state] of windows) paint(window, state);
    }
    return snapshot;
  });
  handle(themeRequests.themeEdit, (_window, edit) => native.themeEdit(dataDir, JSON.stringify(edit)));
  return attach;
}
