import type {BrowserWindow, Rectangle, Size} from 'electron';
import {themeRequests} from '../shared/wiring';
import type {ThemeSnapshot} from '../shared/api';
import type {DesktopHandle} from '../../../app/host/api';
import {supportsSystemBackdrop, supportsWindowOpacity, usesTitleBarOverlay} from './platform';
import {windowTheme, type WindowTheme} from './themeChrome';

export interface ThemeNative {
  themeRead(dataDir: string, dark: boolean, revision?: string): Promise<string>;
  themeEdit(dataDir: string, edit: string): Promise<void>;
  themeWindowCaption(handle: Buffer, bg: number | null, fg: number | null, border: number | null, dark: boolean): void;
}

export interface ThemeScreen {
  getDisplayMatching(rect: Rectangle): {workAreaSize: Size};
}

interface AttachThemeOptions {
  hasSavedPlacement?: boolean | (() => boolean);
}

export function registerTheme(handle: DesktopHandle, native: ThemeNative, dataDir: string, themeScreen?: ThemeScreen) {
  let chrome: WindowTheme | undefined;
  type WindowState = {
    detached: boolean;
    initialized: boolean;
    minWidth: number;
    minHeight: number;
    hasSavedPlacement?: boolean | (() => boolean);
  };
  const windows = new Map<BrowserWindow, WindowState>();
  function paint(window: BrowserWindow, state: WindowState) {
    if (!chrome || window.isDestroyed()) return;
    const work = themeScreen?.getDisplayMatching(window.getBounds()).workAreaSize;
    if (work) {
      window.setMinimumSize(Math.min(chrome.minWidth ?? state.minWidth, work.width), Math.min(chrome.minHeight ?? state.minHeight, work.height));
    }
    if (!state.initialized) {
      state.initialized = true;
      const saved = typeof state.hasSavedPlacement === 'function' ? state.hasSavedPlacement() : Boolean(state.hasSavedPlacement);
      if (!saved && !window.isMaximized()) {
        const width = state.detached ? chrome.detachWidth : chrome.mainWidth, height = state.detached ? chrome.detachHeight : chrome.mainHeight;
        if (width || height) {
          const [w, h] = window.getSize();
          const nextWidth = width ?? w;
          const nextHeight = height ?? h;
          window.setSize(work ? Math.min(nextWidth, work.width) : nextWidth, work ? Math.min(nextHeight, work.height) : nextHeight);
        }
      }
    }
    if (chrome.background) window.setBackgroundColor(chrome.background);
    if (supportsWindowOpacity) window.setOpacity(chrome.opacity);
    if (supportsSystemBackdrop) {
      window.setBackgroundMaterial(chrome.material);
      native.themeWindowCaption(window.getNativeWindowHandle(), chrome.bg, chrome.fg, chrome.border, chrome.darkCaption);
    }
  }
  function attach(window: BrowserWindow, detached: boolean, options?: AttachThemeOptions) {
    const [minWidth, minHeight] = window.getMinimumSize();
    const state: WindowState = {
      detached,
      initialized: false,
      minWidth,
      minHeight,
      hasSavedPlacement: options?.hasSavedPlacement,
    };
    windows.set(window, state);
    window.once('closed', () => windows.delete(window));
    paint(window, state);
  }
  handle(themeRequests.themeRead, async (mainWindow, dark, revision = undefined) => {
    const snapshot = JSON.parse(await native.themeRead(dataDir, dark, revision)) as ThemeSnapshot | null;
    if (snapshot !== null) {
      if (snapshot.schemaVersion !== 1) throw new Error('Unsupported theme snapshot version');
      chrome = windowTheme(snapshot);
      if (usesTitleBarOverlay && !mainWindow.isDestroyed()) {
        mainWindow.setTitleBarOverlay({color: snapshot.values['color.side'], symbolColor: snapshot.values['color.text']});
      }
      if (!supportsSystemBackdrop && chrome.material !== 'none' && snapshot.notices.length < 128) {
        snapshot.notices.push('Theme: System backdrop is not supported in this renderer');
      }
      for (const [window, state] of windows) paint(window, state);
    }
    return snapshot;
  });
  handle(themeRequests.themeEdit, (_window, edit) => native.themeEdit(dataDir, JSON.stringify(edit)));
  return attach;
}
