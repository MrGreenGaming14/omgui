import {useSyncExternalStore} from 'react';
import {applyTheme} from './applyTheme';
import {createThemeStore} from './themeStore';
import {thoughtStreamMode} from './thoughtStream';
import type {ThemeSnapshot} from '../shared/theme';

let schemeQuery: MediaQueryList | undefined;
function systemScheme() {
  return schemeQuery ??= matchMedia('(prefers-color-scheme: dark)');
}
let fullRead = false;
const store = createThemeStore({
  themeRead: (dark, revision) => {
    const full = fullRead;
    fullRead = false;
    return window.omgui.themeRead(dark, full ? undefined : revision);
  },
  themeEdit: edit => window.omgui.themeEdit(edit),
}, () => systemScheme().matches);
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
function workspaceChanged() {
  fullRead = true;
  wake();
}
function onVisibilityChange() {
  if (!document.hidden) wake();
}

export function attachTheme(root: HTMLElement) {
  roots.add(root);
  if (painted) applyTheme(painted, root);
  if (roots.size === 1) {
    wake();
    if (!window.omgui.webAccess) window.addEventListener('omgui-workspace-changed', workspaceChanged);
    else timer = window.setInterval(() => {
      for (const root of roots) {
        if (!root.ownerDocument.hidden) { void store.refresh(); break; }
      }
    }, 500);
    systemScheme().addEventListener('change', wake);
    window.addEventListener('focus', wake);
    document.addEventListener('visibilitychange', onVisibilityChange);
  }
  return () => {
    roots.delete(root);
    applyTheme(null, root);
    if (!roots.size) {
      clearInterval(timer);
      window.removeEventListener('omgui-workspace-changed', workspaceChanged);
      systemScheme().removeEventListener('change', wake);
      window.removeEventListener('focus', wake);
      document.removeEventListener('visibilitychange', onVisibilityChange);
    }
  };
}

export function refreshTheme() {
  void store.refresh(true);
}

export function activeThemeId(): string {
  return store.getSnapshot().snapshot?.active ?? '';
}

export const editTheme = store.edit;

const readThoughtStream = () => thoughtStreamMode(store.getSnapshot().snapshot?.values);

export function useThoughtStreamMode() {
  return useSyncExternalStore(store.subscribe, readThoughtStream);
}

export function useLiveTheme() {
  return {...useSyncExternalStore(store.subscribe, store.getSnapshot), edit: store.edit};
}
