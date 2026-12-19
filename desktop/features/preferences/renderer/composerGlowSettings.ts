import {useSyncExternalStore} from 'react';
import type {ComposerGlowSettings} from '../shared/api';

const listeners = new Set<() => void>();
let current: {glow: ComposerGlowSettings; reduceMotion: boolean | null} | undefined;

export function publishGlowSettings(glow: ComposerGlowSettings, reduceMotion: boolean | null) {
  const previous = current?.glow;
  if (previous && current?.reduceMotion === reduceMotion && previous.enabled === glow.enabled &&
      previous.voice === glow.voice && previous.working === glow.working && previous.waiting === glow.waiting &&
      previous.source === glow.source && previous.palette === glow.palette &&
      previous.colors.every((color, i) => color === glow.colors[i])) return;
  current = {glow, reduceMotion};
  for (const notify of listeners) notify();
}

function subscribe(notify: () => void) {
  listeners.add(notify);
  return () => { listeners.delete(notify); };
}

const snapshot = () => current;

export function useGlowSettings() {
  return useSyncExternalStore(subscribe, snapshot, snapshot);
}
