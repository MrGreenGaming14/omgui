import {useSyncExternalStore} from 'react';

// System-level media query plus the app's explicit override attribute. Every
// consumer shares one observer so no extra DOM listeners spin up per hook use.
const systemMotion = matchMedia('(prefers-reduced-motion: reduce)');
const motionPreference = 'data-omgui-reduce-motion';
const motionListeners = new Set<() => void>();
const notifyMotion = () => { for (const change of motionListeners) change(); };
let motionObserver: MutationObserver | undefined;

function subscribeReducedMotion(change: () => void) {
  motionListeners.add(change);
  if (motionListeners.size === 1) {
    motionObserver = new MutationObserver(notifyMotion);
    motionObserver.observe(document.documentElement, {attributes: true, attributeFilter: [motionPreference]});
    systemMotion.addEventListener('change', notifyMotion);
  }
  return () => {
    motionListeners.delete(change);
    if (!motionListeners.size) {
      motionObserver?.disconnect();
      motionObserver = undefined;
      systemMotion.removeEventListener('change', notifyMotion);
    }
  };
}

function readReducedMotion() {
  const preference = document.documentElement.getAttribute(motionPreference);
  return preference === null ? systemMotion.matches : preference === 'true';
}

const ignoreMotionChanges = () => () => {};
const motionNotUsed = () => false;

export function useReducedMotion(active: boolean) {
  return useSyncExternalStore(active ? subscribeReducedMotion : ignoreMotionChanges,
    active ? readReducedMotion : motionNotUsed);
}
