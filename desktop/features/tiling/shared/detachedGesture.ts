export type AllowsDetachedGesture = (tile: string, action: string) => boolean;

export const DETACHED_GESTURE_MS = 1_500;

interface DetachedGestureGrants {
  register(windowId: number, tile: string): void;
  nativeInput(windowId: number): void;
  blur(windowId: number): void;
  release(windowId: number): void;
  authorize(focusedWindowId: number | null, action: string): boolean;
}

export function createDetachedGestureGrants(allowsDetachedGesture: AllowsDetachedGesture,
  now: () => number = () => performance.now()): DetachedGestureGrants {
  const windows = new Map<number, {tile: string; until: number}>();
  return {
    register(windowId, tile) {
      windows.set(windowId, {tile, until: 0});
    },
    nativeInput(windowId) {
      const record = windows.get(windowId);
      if (record) record.until = now() + DETACHED_GESTURE_MS;
    },
    blur(windowId) {
      const record = windows.get(windowId);
      if (record) record.until = 0;
    },
    release(windowId) {
      windows.delete(windowId);
    },
    authorize(focusedWindowId, action) {
      if (focusedWindowId === null) return false;
      const record = windows.get(focusedWindowId);
      if (!record || record.until === 0 || now() >= record.until) return false;
      if (!allowsDetachedGesture(record.tile, action)) return false;
      record.until = 0;
      return true;
    },
  };
}
