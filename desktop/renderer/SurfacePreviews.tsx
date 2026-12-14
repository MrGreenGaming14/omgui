import {createContext, useContext, useEffect, useRef, useState, type ReactNode} from 'react';
import {Text} from '@astryxdesign/core/Text';
import type {SurfacePreview, SurfacePreviewTarget} from '../shared/surfaces';
import {SurfacePreviewCard} from './SurfacePreviewCard';

export const ChatSurfaces = createContext<{
  session: string | null;
  active: string | null;
  reveal: (session: string, uri: string) => void;
} | null>(null);

/** The message a reference belongs to. A file rewritten in a later turn previews anew
 * there, while a remount of the same message reuses its picture. */
export const PreviewScope = createContext('');

const MAX_IN_FLIGHT = 2;
const MAX_CACHE = 64;
const cache = new Map<string, SurfacePreview | null>();
const pending = new Map<string, Promise<SurfacePreview | null>>();
const queue: Array<() => void> = [];
let inFlight = 0;

function previewKey(session: string, scope: string, kind: SurfacePreviewTarget['kind'], value: string): string {
  return `${session}\0${scope}\0${kind}\0${value}`;
}

function getCachedPreview(key: string): SurfacePreview | null | undefined {
  if (!cache.has(key)) return undefined;
  const value = cache.get(key)!;
  cache.delete(key);
  cache.set(key, value);
  return value;
}

function setCachedPreview(key: string, value: SurfacePreview | null) {
  if (cache.has(key)) cache.delete(key);
  else if (cache.size >= MAX_CACHE) {
    const oldest = cache.keys().next().value;
    if (oldest !== undefined) cache.delete(oldest);
  }
  cache.set(key, value);
}

function pump() {
  while (inFlight < MAX_IN_FLIGHT && queue.length > 0) {
    const start = queue.shift()!;
    inFlight++;
    start();
  }
}

function enqueue<T>(run: () => Promise<T>): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    queue.push(() => {
      let task: Promise<T>;
      try {
        task = run();
      } catch (error) {
        inFlight--;
        pump();
        reject(error);
        return;
      }
      task.then(resolve, reject).finally(() => {
        inFlight--;
        pump();
      });
    });
    pump();
  });
}

function thumbnail(key: string, session: string, kind: SurfacePreviewTarget['kind'], value: string) {
  const cached = getCachedPreview(key);
  if (cached !== undefined) return Promise.resolve(cached);
  const loading = pending.get(key);
  if (loading) return loading;
  const request = enqueue(() => window.omgui.surfacesPreview(session, {kind, value}))
    .then(result => {
      setCachedPreview(key, result);
      return result;
    })
    .finally(() => pending.delete(key));
  pending.set(key, request);
  return request;
}

function cardKind({kind, value}: SurfacePreviewTarget) {
  if (kind === 'url' || value.startsWith('surface://browser/')) return 'browser';
  if (kind === 'surface') return value.startsWith('surface://vm/') ? 'desktop' : 'surface';
  if (/\.x?html?$/i.test(value)) return 'browser';
  return /\.(?:png|jpe?g|webp|gif|bmp)$/i.test(value) ? 'image' : 'document';
}

/** Only the visible, session-scoped tile owns a live renderer. Cards hold a single PNG. */
export function SurfaceReference({session, target, description, fallback, className}: {
  session: string; target: SurfacePreviewTarget; description: string; fallback?: ReactNode; className?: string;
}) {
  const navigation = useContext(ChatSurfaces);
  const scope = useContext(PreviewScope);
  const {kind, value} = target;
  const enabled = navigation?.session === session;
  const key = previewKey(session, scope, kind, value);
  const element = useRef<HTMLSpanElement>(null);
  const [preview, setPreview] = useState<SurfacePreview | null | undefined>(() => (enabled ? getCachedPreview(key) : undefined));
  const [opened, setOpened] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const type = cardKind(target);
  const optional = kind === 'url' || (kind === 'file' && type === 'browser');
  useEffect(() => {
    if (!enabled) {
      setPreview(undefined);
      return;
    }
    const cached = getCachedPreview(key);
    if (cached !== undefined) {
      setPreview(cached);
      return;
    }
    setPreview(undefined);
    const node = element.current;
    const view = node?.ownerDocument.defaultView;
    if (!view || !node) return;
    let disposed = false;
    const observer = new view.IntersectionObserver(([entry]) => {
      if (!entry?.isIntersecting) return;
      observer.disconnect();
      void thumbnail(key, session, kind, value).then(result => {
        if (!disposed) setPreview(result);
      }, () => { if (!disposed) setPreview(null); });
    }, {rootMargin: '400px'});
    observer.observe(node);
    return () => { disposed = true; observer.disconnect(); };
  }, [enabled, key, kind, session, value]);

  if (!enabled || !navigation) return fallback;
  if (preview === null && fallback !== undefined) return fallback;
  // Unmatched web links remain text. Scrolling or clicking one must not start a browser.
  if (optional && !preview) return <Text as="span" type="inherit" ref={element}>{fallback}</Text>;
  const uri = opened ?? preview?.uri ?? (kind === 'surface' ? value : undefined);
  const name = kind === 'url' ? new URL(value).host : kind === 'surface' ? description || value : value.split(/[/\\]/).at(-1) || value;
  const open = async () => {
    if (busy) return;
    setBusy(true);
    setError(undefined);
    try {
      // Keep the gesture-gated call synchronous with the click. Native revalidates
      // the file even when a prior click already opened a tab for these bytes.
      const selected = kind === 'file' && type !== 'browser'
        ? (await window.omgui.surfacesOpenSessionFile(session, value)).uri : uri;
      if (!selected) return;
      cache.delete(key);
      if (!element.current) return;
      setOpened(selected);
      navigation.reveal(session, selected);
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : 'Could not open this surface.');
    } finally { setBusy(false); }
  };
  return <Text as="span" type="inherit" ref={element}
    className={className ? `surface-preview-reference ${className}` : 'surface-preview-reference'} data-transcript-text="">
    <SurfacePreviewCard name={name} description={description} kind={type} preview={preview}
      active={!!uri && navigation.active === uri} busy={busy} onOpen={() => void open()} />
    {error && <Text as="span" type="supporting" role="alert">{error}</Text>}
  </Text>;
}

export function SurfaceGallery({session, references}: {
  session: string; references: readonly {target: SurfacePreviewTarget; label: string}[];
}) {
  if (references.length === 0) return null;
  return (
    <Text as="span" type="inherit" className="surface-preview-gallery">
      {references.map(({target, label}) => (
        <SurfaceReference key={`${target.kind}\0${target.value}`} session={session} target={target}
          description={label} fallback={null} className="surface-preview-item" />
      ))}
    </Text>
  );
}
