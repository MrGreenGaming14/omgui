import type {
  SurfaceButton, SurfaceEntry, SurfaceInput, SurfaceLink, SurfaceModifiers, SurfaceMode, SurfacesSnapshot,
} from '../shared/surfaces';

/** The tab that shows the launcher instead of a surface. */
export const LAUNCHER = 'launcher';
const TAB_LABEL_CHARS = 18;
const LINE_PX = 40;
export const ZOOM = {min: 0.25, max: 4, step: 1.25} as const;

/** The surface the tile shows: the user's choice while it is open, else the first open one. */
export function activeSurface(open: readonly SurfaceEntry[], choice: string | null): SurfaceEntry | null {
  if (choice === LAUNCHER) return null;
  return open.find(entry => entry.uri === choice) ?? open[0] ?? null;
}

export function tabLabel(name: string): string {
  const chars = [...name];
  return chars.length > TAB_LABEL_CHARS ? `${chars.slice(0, TAB_LABEL_CHARS - 1).join('').trimEnd()}…` : name;
}

export function kindLabel(server: string, mode: SurfaceMode): string {
  if (server === 'browser') return 'Browser';
  if (server === 'docs' || mode === 'document') return 'Document';
  if (server === 'vm') return 'VM or desktop (VNC)';
  return server;
}

export function browserNote(snapshot: SurfacesSnapshot): {text: string; warning: boolean} {
  const {browser} = snapshot;
  if (!browser) {
    return {text: 'No Chrome or Chromium installed. Install one, or run `npx playwright install chromium`.', warning: true};
  }
  const kind = snapshot.capture === 'virtualDisplay' ? 'Headed' : 'Headless';
  const sandbox = browser.sandbox ? '' : ', without Chrome’s sandbox (this kernel restricts user namespaces)';
  return {text: `${kind} ${browser.label}${sandbox}`, warning: false};
}

export function captureNote(snapshot: SurfacesSnapshot): {text: string; warning: boolean} | null {
  if (snapshot.virtualDisplayUnavailable !== null) {
    return {text: `Virtual display unavailable: ${snapshot.virtualDisplayUnavailable}`, warning: true};
  }
  if (snapshot.capturePending) {
    return {text: 'The open browser tabs keep the current capture; new tabs use this one once they close.', warning: false};
  }
  if (snapshot.capture === 'virtualDisplay') {
    return {text: 'Each tab runs headed Chrome on its own Xvfb display, captured raw.', warning: false};
  }
  return null;
}

export interface Size {
  width: number;
  height: number;
}

export interface Placement {
  scale: number;
  x: number;
  y: number;
}

/** Where a picture of `size` sits when fitted into `box`, centered, as `object-fit: contain` puts it. */
export function placement(box: Size, size: Size): Placement | null {
  if (box.width <= 0 || box.height <= 0 || size.width <= 0 || size.height <= 0) return null;
  const scale = Math.min(box.width / size.width, box.height / size.height);
  return {scale, x: (box.width - size.width * scale) / 2, y: (box.height - size.height * scale) / 2};
}

/** A point in the box as surface pixels; outside the picture it is null unless clamped (a drag). */
export function toSurface(point: {x: number; y: number}, place: Placement, size: Size, clamp: boolean):
  {x: number; y: number} | null {
  const x = (point.x - place.x) / place.scale;
  const y = (point.y - place.y) / place.scale;
  if (x >= 0 && y >= 0 && x < size.width && y < size.height) return {x, y};
  if (!clamp) return null;
  return {x: Math.min(Math.max(x, 0), size.width - 1), y: Math.min(Math.max(y, 0), size.height - 1)};
}

export function modifiers(event: {shiftKey: boolean; ctrlKey: boolean; altKey: boolean; metaKey: boolean}): SurfaceModifiers {
  return {shift: event.shiftKey, ctrl: event.ctrlKey, alt: event.altKey, meta: event.metaKey};
}

export function mouseButton(button: number): SurfaceButton | null {
  return (['left', 'middle', 'right', 'back', 'forward'] as const)[button] ?? null;
}

/** Wheel movement in surface pixels; positive scrolls down and right, as the DOM does. */
export function wheelDelta(event: {deltaX: number; deltaY: number; deltaMode: number}, scale: number, pageHeight: number):
  {dx: number; dy: number} {
  const unit = event.deltaMode === 1 ? LINE_PX : event.deltaMode === 2 ? pageHeight : 1;
  const limit = (value: number) => Math.max(-100_000, Math.min(100_000, value * unit / scale));
  return {dx: limit(event.deltaX), dy: limit(event.deltaY)};
}

/**
 * The input for a key event, as the Rust tile sends it: a printable key without a
 * shortcut modifier types its text, everything else is a key press or release.
 * `held` tracks the pressed keys, so a release is sent only for a key whose press was.
 */
export function keyInput(
  event: {key: string; code: string; shiftKey: boolean; ctrlKey: boolean; altKey: boolean; metaKey: boolean},
  pressed: boolean,
  held: string[],
): SurfaceInput | null {
  const mods = modifiers(event);
  if (!event.key || event.key === 'Unidentified' || event.key === 'Dead' || event.key === 'Process') return null;
  if (pressed) {
    const chord = mods.ctrl || mods.alt || mods.meta;
    if (!chord && [...event.key].length === 1 && !/\p{Cc}/u.test(event.key)) return {kind: 'text', text: event.key};
    if (!held.includes(event.code)) held.push(event.code);
  } else {
    const index = held.indexOf(event.code);
    if (index < 0) return null;
    held.splice(index, 1);
  }
  return {kind: 'key', key: event.key, code: event.code, pressed, modifiers: mods};
}

/**
 * Sends a surface's input one event at a time, in order. Pointer moves that pile up
 * behind a slow send collapse into the newest, so input never lags far behind the pointer.
 */
export class InputQueue {
  private readonly pending: SurfaceInput[] = [];
  private sending = false;

  constructor(
    private readonly send: (input: SurfaceInput) => Promise<void>,
    private readonly failed: (error: unknown) => void,
  ) {}

  push(input: SurfaceInput): void {
    const last = this.pending.at(-1);
    if (input.kind === 'mouseMove' && last?.kind === 'mouseMove') this.pending[this.pending.length - 1] = input;
    else if (input.kind === 'resize' && last?.kind === 'resize') this.pending[this.pending.length - 1] = input;
    else this.pending.push(input);
    if (!this.sending) void this.drain();
  }

  get size(): number {
    return this.pending.length;
  }

  private async drain(): Promise<void> {
    this.sending = true;
    try {
      for (let input = this.pending.shift(); input; input = this.pending.shift()) {
        try {
          await this.send(input);
        } catch (error) {
          this.failed(error);
        }
      }
    } finally {
      this.sending = false;
    }
  }
}

/**
 * Reads the session's surfaces until stopped, passing on each snapshot that changed.
 * A read is dropped when it lands after the tile stopped (a session switch or unmount),
 * so one session's surfaces never appear under another, and a failed read retries.
 */
export async function followSurfaces(
  read: (revision: string | null) => Promise<SurfacesSnapshot | null>,
  show: (snapshot: SurfacesSnapshot) => void,
  clear: () => void,
  fail: (error: unknown) => void,
  retry: () => Promise<void>,
  running: () => boolean,
): Promise<void> {
  let revision: string | null = null;
  while (running()) {
    try {
      const next = await read(revision);
      if (!running()) return;
      if (next) {
        revision = next.revision;
        show(next);
      }
      clear();
    } catch (error) {
      if (!running()) return;
      fail(error);
      revision = null;
      await retry();
    }
  }
}

export function nextZoom(zoom: number, larger: boolean): number {
  return larger ? Math.min(zoom * ZOOM.step, ZOOM.max) : Math.max(zoom / ZOOM.step, ZOOM.min);
}

/** The link under a point of a page, in page units. */
export function linkAt(links: readonly SurfaceLink[], x: number, y: number): {link: SurfaceLink; index: number} | null {
  const index = links.findIndex(link => x >= link.x && y >= link.y && x <= link.x + link.width && y <= link.y + link.height);
  return index < 0 ? null : {link: links[index]!, index};
}
