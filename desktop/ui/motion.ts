import {useSyncExternalStore} from 'react';

let motionQuery: MediaQueryList | undefined;
function systemMotion() {
  return motionQuery ??= matchMedia('(prefers-reduced-motion: reduce)');
}
const motionPreference = 'data-omgui-reduce-motion';
const motionListeners = new Set<() => void>();
const notifyMotion = () => { for (const change of motionListeners) change(); };
let motionObserver: MutationObserver | undefined;

function subscribeReducedMotion(change: () => void) {
  motionListeners.add(change);
  if (motionListeners.size === 1) {
    motionObserver = new MutationObserver(notifyMotion);
    motionObserver.observe(document.documentElement, {attributes: true, attributeFilter: [motionPreference]});
    systemMotion().addEventListener('change', notifyMotion);
  }
  return () => {
    motionListeners.delete(change);
    if (!motionListeners.size) {
      motionObserver?.disconnect();
      motionObserver = undefined;
      systemMotion().removeEventListener('change', notifyMotion);
    }
  };
}

export function reducedMotion(preference: string | null, system: () => Pick<MediaQueryList, 'matches'>) {
  return preference === null ? system().matches : preference === 'true';
}

function readReducedMotion() {
  return reducedMotion(document.documentElement.getAttribute(motionPreference), systemMotion);
}

const ignoreMotionChanges = () => () => {};
const motionNotUsed = () => false;

export function useReducedMotion(active: boolean) {
  return useSyncExternalStore(active ? subscribeReducedMotion : ignoreMotionChanges,
    active ? readReducedMotion : motionNotUsed);
}
