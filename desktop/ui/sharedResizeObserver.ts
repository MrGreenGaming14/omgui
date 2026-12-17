import {release, targets, watch} from './resizeOwners';

type Callback = (entry: ResizeObserverEntry) => void;

export function isResizeObserved(element: Element) {
  return targets.has(element);
}

export function observeResize(element: Element, callback: Callback) {
  let target = targets.get(element);
  if (!target) {
    target = {callbacks: new Map()};
    targets.set(element, target);
  }
  const {callbacks} = target;
  callbacks.set(callback, (callbacks.get(callback) ?? 0) + 1);
  watch(element, target);
  callback({target: element} as ResizeObserverEntry);
  let active = true;
  return () => {
    if (!active) return;
    active = false;
    unobserveResize(element, callback);
  };
}

export function unobserveResize(element: Element, callback?: Callback) {
  const target = targets.get(element);
  if (!target) return;
  if (callback != null) {
    const {callbacks} = target;
    const count = callbacks.get(callback);
    if (!count) return;
    if (count > 1) {
      callbacks.set(callback, count - 1);
      return;
    }
    callbacks.delete(callback);
    if (callbacks.size) return;
  }
  targets.delete(element);
  release(element, target);
}

export function observeResizeAfterLayout(element: Element, onResize: (entry: ResizeObserverEntry | null) => void) {
  if (!element.ownerDocument.defaultView?.ResizeObserver) return null;
  const shared = isResizeObserved(element);
  let active = false;
  const stop = observeResize(element, entry => {
    if (active) onResize(entry);
  });
  active = true;
  if (shared) queueMicrotask(() => {
    if (active) onResize(null);
  });
  return () => {
    active = false;
    stop();
  };
}

export function splitFirstResizeDelivery(onFirst: () => void, onLater: () => void) {
  let phase: 'waiting' | 'first' | 'later' = 'waiting';
  return () => {
    if (phase === 'later') return onLater();
    if (phase === 'first') return;
    phase = 'first';
    queueMicrotask(() => { phase = 'later'; });
    onFirst();
  };
}
