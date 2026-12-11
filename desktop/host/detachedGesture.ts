import { BrowserWindow } from 'electron';
import { createDetachedGestureGrants } from '../shared/detachedGesture';

/**
 * Ties native input on detached popups to the action-scoped gesture the main
 * frame may borrow. Only popups authorized by the tile window policy are
 * attached, and only the currently focused one can spend a gesture.
 */
export function createDetachedGestureGate() {
  const grants = createDetachedGestureGrants();
  return {
    attach(window: BrowserWindow, tile: string): void {
      const id = window.webContents.id;
      const contents = window.webContents;
      grants.register(id, tile);
      contents.on('before-mouse-event', (_event, mouse) => {
        // A click focuses the popup first on some platforms, so the raw input
        // is the evidence; authorization still requires current focus.
        if (mouse.type === 'mouseDown' || mouse.type === 'mouseUp') grants.nativeInput(id);
      });
      contents.on('before-input-event', (_event, input) => {
        // Enter activates on keydown and Space on keyup, so both count. The
        // gesture outlives the keyup and survives until the click handler runs.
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
