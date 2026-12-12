import {useSyncExternalStore} from 'react';
import {applyTheme} from './applyTheme';
import {createThemeStore} from './themeStore';
import type {ThemeSnapshot} from '../shared/theme';

const scheme = matchMedia('(prefers-color-scheme: dark)');
const store = createThemeStore(window.omgui, () => scheme.matches);
const roots = new Set<HTMLElement>();
let timer: number | undefined;
let painted: ThemeSnapshot | null = null;
store.subscribe(() => {
  const {snapshot} = store.getSnapshot();
  if (painted === snapshot) return;
  painted = snapshot;
  for (const root of roots) applyTheme(snapshot, root);
});
function wake() { void store.refresh(true); }
function onVisibilityChange() {
  if (!document.hidden) wake();
}

/** Detached tiles are React portals owned by this renderer; never grant their
 * about:blank documents a preload bridge. Paint them from the same snapshot. */
export function attachTheme(root: HTMLElement) {
  roots.add(root);
  if (painted) applyTheme(painted, root);
  if (roots.size === 1) {
    wake();
    timer = window.setInterval(() => {
      for (const root of roots) {
        if (!root.ownerDocument.hidden) { void store.refresh(); break; }
      }
    }, 500);
    scheme.addEventListener('change', wake);
    window.addEventListener('focus', wake);
    document.addEventListener('visibilitychange', onVisibilityChange);
  }
  return () => {
    roots.delete(root);
    applyTheme(null, root);
    if (!roots.size) {
      clearInterval(timer);
      scheme.removeEventListener('change', wake);
      window.removeEventListener('focus', wake);
      document.removeEventListener('visibilitychange', onVisibilityChange);
    }
  };
}

/** Repaints after another view changed the active theme, e.g. a profile switch. */
export function refreshTheme() {
  void store.refresh(true);
}

/** The active theme ID for button scripts, or an empty string before the first snapshot. */
export function activeThemeId(): string {
  return store.getSnapshot().snapshot?.active ?? '';
}

export const editTheme = store.edit;

export function useLiveTheme() {
  return {...useSyncExternalStore(store.subscribe, store.getSnapshot), edit: store.edit};
}
