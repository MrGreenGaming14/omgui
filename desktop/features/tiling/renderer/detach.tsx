import {client} from './client';
import {Button} from '@astryxdesign/core/Button';
import {useCallback, useEffect, useLayoutEffect, useRef, useState} from 'react';
import {createPortal} from 'react-dom';
import {useSlots} from './slots';
import {detachedDocumentCSP} from '../shared/detachedView';
import type {Tile} from '../shared/api';
import {appendMount} from '../../../ui/resizeOwners';

interface DetachedWindow {
  readonly popup: Window;
  readonly root: HTMLElement;
  readonly title: string;
}

interface OpenWindow extends DetachedWindow {
  dispose(): void;
}

const themeAttributes = ['class', 'lang', 'dir', 'data-astryx-theme', 'data-astryx-scheme', 'data-theme', 'data-omgui-reduce-motion'];

function prepareDocument(child: Document, title: string, attachTheme: ReturnType<typeof useSlots>['attachTheme']) {
  child.title = `${title} — Oh My GUI`;
  const policy = child.createElement('meta');
  policy.httpEquiv = 'Content-Security-Policy';
  policy.content = detachedDocumentCSP(document.location.href);
  child.head.append(policy);
  const styles: Promise<void>[] = [];
  for (const source of document.head.querySelectorAll<HTMLLinkElement>('link[rel~="stylesheet"][href]')) {
    const link = child.createElement('link');
    link.rel = 'stylesheet';
    link.href = source.href;
    link.media = source.media;
    link.disabled = source.disabled;
    if (!link.disabled) styles.push(new Promise((resolve, reject) => {
      link.onload = () => resolve();
      link.onerror = () => reject(new Error(`Failed to load ${link.href}`));
    }));
    child.head.append(link);
  }
  const devStyles = process.env.NODE_ENV === 'development' ? new MutationObserver(syncStyles) : null;
  function syncStyles() {
    for (const style of child.head.querySelectorAll('style[data-vite-dev-id]')) style.remove();
    for (const style of document.head.querySelectorAll('style[data-vite-dev-id]')) {
      child.head.append(style.cloneNode(true));
    }
  }
  if (devStyles) {
    syncStyles();
    devStyles.observe(document.head, {childList: true, subtree: true});
  }
  const source = document.documentElement;
  const target = child.documentElement;
  const chatProperties = ['--omgui-chat-width', '--omgui-chat-text-scale'];
  function syncTheme() {
    for (const name of themeAttributes) {
      const value = source.getAttribute(name);
      if (value === null) target.removeAttribute(name);
      else target.setAttribute(name, value);
    }
    for (const name of chatProperties) {
      const value = source.style.getPropertyValue(name);
      if (value) target.style.setProperty(name, value);
      else target.style.removeProperty(name);
    }
  }
  syncTheme();
  const observer = new MutationObserver(syncTheme);
  observer.observe(source, {attributes: true, attributeFilter: [...themeAttributes, 'style']});
  const root = child.createElement('section');
  root.id = 'root';
  child.body.append(root);
  const detachTheme = attachTheme(target);
  const loaded = Promise.all(styles).then(() => {
    const active = [...document.fonts].filter(font => font.status === 'loaded');
    return Promise.all([...child.fonts].filter(font => active.some(source => source.family === font.family &&
      source.weight === font.weight && source.style === font.style && source.unicodeRange === font.unicodeRange)).map(font => font.load()));
  });
  return {root, loaded, dispose() { observer.disconnect(); devStyles?.disconnect(); detachTheme(); }};
}

export function useDetachedTiles(onRestore: (tile: Tile) => void) {
  const {attachTheme} = useSlots();
  const registry = useRef<Map<Tile, OpenWindow>>(null);
  const entries = registry.current ??= new Map<Tile, OpenWindow>();
  const [windows, setWindows] = useState<ReadonlyMap<Tile, DetachedWindow>>(() => new Map());
  const restore = useRef(onRestore);
  useLayoutEffect(() => { restore.current = onRestore; }, [onRestore]);

  const redock = useCallback((tile: Tile) => {
    const record = entries.get(tile);
    if (!record) return;
    entries.delete(tile);
    record.dispose();
    setWindows(current => {
      if (!current.has(tile)) return current;
      const next = new Map(current);
      next.delete(tile);
      return next;
    });
    restore.current(tile);
  }, [entries]);

  const open = useCallback((tile: Tile, title: string): boolean => {
    const existing = entries.get(tile);
    if (existing && !existing.popup.closed) {
      existing.popup.focus();
      return true;
    }
    if (existing) redock(tile);

    const name = client().authorizeTileWindow(tile);
    if (!name) return false;
    const popup = window.open('about:blank', name);
    if (!popup) return false;
    let child: Document | undefined;
    try {
      if (popup.location.href === 'about:blank') child = popup.document;
    } catch {
    }
    if (!child) {
      popup.close();
      return false;
    }
    popup.opener = null;

    const {root, loaded, dispose} = prepareDocument(child, title, attachTheme);
    let closing = false;
    const closed = () => {
      closing = true;
      if (entries.get(tile) === record) redock(tile);
    };
    const record: OpenWindow = {
      popup, root, title,
      dispose() {
        dispose();
        if (!closing && !popup.closed) {
          popup.removeEventListener('pagehide', closed);
          popup.close();
        }
      },
    };
    popup.addEventListener('pagehide', closed, {once: true});
    entries.set(tile, record);
    loaded.then(() => {
      if (entries.get(tile) === record) setWindows(current => new Map(current).set(tile, record));
    }, error => {
      if (entries.get(tile) === record) {
        console.error(error);
        redock(tile);
      }
    });
    return true;
  }, [attachTheme, entries, redock]);

  const disposeAll = useCallback(() => {
    for (const record of entries.values()) record.dispose();
    entries.clear();
  }, [entries]);
  const closeAll = useCallback(() => {
    if (!entries.size) return;
    disposeAll();
    setWindows(new Map());
  }, [disposeAll, entries]);

  useLayoutEffect(() => {
    const onFocus = () => {
      for (const [tile, record] of entries) {
        if (record.popup.closed) redock(tile);
      }
    };
    window.addEventListener('focus', onFocus);
    return () => {
      window.removeEventListener('focus', onFocus);
      disposeAll();
    };
  }, [disposeAll, entries, redock]);

  const focus = useCallback((tile: Tile) => {
    const record = entries.get(tile);
    if (!record) return;
    if (record.popup.closed) redock(tile);
    else record.popup.focus();
  }, [entries, redock]);

  return {windows, open, focus, redock, closeAll};
}

export function DetachedTile({tile, window: detached, mount, onReturn, locked}: {
  tile: Tile;
  window: DetachedWindow;
  mount: HTMLElement;
  onReturn: () => void;
  locked: boolean;
}) {
  const body = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    const slot = body.current!;
    appendMount(slot, mount);
    return () => { if (mount.parentNode === slot) mount.remove(); };
  }, [detached.root, mount]);

  return createPortal(
    <section className="detached-tile" data-detached-tile={tile} aria-label={detached.title}>
      <header className="detached-tile-header">
        <strong>{detached.title}</strong>
        <Button label="Return to workspace" size="sm" variant="ghost" isDisabled={locked} onClick={onReturn} />
      </header>
      <section className="detached-tile-body" ref={body} />
    </section>,
    detached.root,
  );
}
