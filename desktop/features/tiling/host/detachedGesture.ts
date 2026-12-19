import { BrowserWindow } from 'electron';
import { createDetachedGestureGrants, type AllowsDetachedGesture } from '../shared/detachedGesture';

export function createDetachedGestureGate(allows: AllowsDetachedGesture) {
  const grants = createDetachedGestureGrants(allows);
  return {
    attach(window: BrowserWindow, tile: string): void {
      const id = window.webContents.id;
      const contents = window.webContents;
      grants.register(id, tile);
      contents.on('before-mouse-event', (_event, mouse) => {
        if (mouse.type === 'mouseDown' || mouse.type === 'mouseUp') grants.nativeInput(id);
      });
      contents.on('before-input-event', (_event, input) => {
        if (input.type === 'keyDown' || input.type === 'keyUp') grants.nativeInput(id);
      });
      window.on('blur', () => grants.blur(id));
      window.on('closed', () => grants.release(id));
    },
    authorize(action: string): boolean {
      const focused = BrowserWindow.getFocusedWindow();
      return grants.authorize(focused?.webContents.id ?? null, action);
    },
  };
}
