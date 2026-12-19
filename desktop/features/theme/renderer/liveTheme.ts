import {client} from './client';
import {useSyncExternalStore} from 'react';
import {applyTheme} from './applyTheme';
import {createThemeStore} from './themeStore';
import {thoughtStreamMode, thoughtStreams} from './thoughtStream';
import type {ThemeSnapshot} from '../shared/api';

let schemeQuery: MediaQueryList | undefined;
function systemScheme() {
  return schemeQuery ??= matchMedia('(prefers-color-scheme: dark)');
}
let fullRead = false;
const store = createThemeStore({
  themeRead: (dark, revision) => {
    const full = fullRead;
    fullRead = false;
    return client().themeRead(dark, full ? undefined : revision);
  },
  themeEdit: edit => client().themeEdit(edit),
}, () => systemScheme().matches);
const roots = new Set<HTMLElement>();
let stopUpdates: () => void;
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

export function watchThemeUpdates(events: EventTarget, desktop: boolean, onWorkspace: () => void, poll: () => void) {
  if (!desktop) {
    events.addEventListener('omgui-workspace-changed', onWorkspace);
    return () => events.removeEventListener('omgui-workspace-changed', onWorkspace);
  }
  const timer = setInterval(poll, 500);
  return () => clearInterval(timer);
}

export function attachTheme(root: HTMLElement) {
  roots.add(root);
  if (painted) applyTheme(painted, root);
  if (roots.size === 1) {
    wake();
    stopUpdates = watchThemeUpdates(window, client().host === 'desktop', workspaceChanged, () => {
      for (const root of roots) {
        if (!root.ownerDocument.hidden) { void store.refresh(); break; }
      }
    });
    systemScheme().addEventListener('change', wake);
    window.addEventListener('focus', wake);
    document.addEventListener('visibilitychange', onVisibilityChange);
  }
  return () => {
    roots.delete(root);
    applyTheme(null, root);
    if (!roots.size) {
      stopUpdates();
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

const readThoughtStream = () => thoughtStreams[thoughtStreamMode(store.getSnapshot().snapshot?.values)];

export function useThoughtStream() {
  return useSyncExternalStore(store.subscribe, readThoughtStream);
}

export function useLiveTheme() {
  return {...useSyncExternalStore(store.subscribe, store.getSnapshot), edit: store.edit};
}
