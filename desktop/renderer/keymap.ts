export type KeyModifier = 'primary' | 'ctrl' | 'alt' | 'shift' | 'meta';
export type ShortcutScope = 'workspace' | 'layout' | 'conversation';

export interface KeyChord {
  readonly key: string;
  readonly code?: string;
  readonly modifiers: readonly KeyModifier[];
}

export interface KeymapEntry<Id extends string = string, Scope extends ShortcutScope = ShortcutScope> {
  readonly id: Id;
  readonly label: string;
  readonly keys: KeyChord;
  readonly scope: Scope;
  /** True when the shortcut should still fire while an editable input or terminal is focused. */
  readonly global: boolean;
}

export const KEYMAP = [
  // Workspace commands run through the workspace's action callback.
  {
    id: 'session.new',
    label: 'New session',
    keys: {key: 'n', code: 'KeyN', modifiers: ['primary']},
    scope: 'workspace',
    global: true,
  },
  {
    id: 'session.next',
    label: 'Next session',
    keys: {key: 'Tab', code: 'Tab', modifiers: ['ctrl']},
    scope: 'workspace',
    global: true,
  },
  {
    id: 'session.previous',
    label: 'Previous session',
    keys: {key: 'Tab', code: 'Tab', modifiers: ['ctrl', 'shift']},
    scope: 'workspace',
    global: true,
  },
  {
    id: 'session.first',
    label: 'First visible session',
    keys: {key: '1', code: 'Digit1', modifiers: ['primary']},
    scope: 'workspace',
    global: true,
  },
  {
    id: 'project.next',
    label: 'First session in next project',
    keys: {key: 'PageDown', code: 'PageDown', modifiers: ['primary']},
    scope: 'workspace',
    global: true,
  },
  {
    id: 'project.previous',
    label: 'First session in previous project',
    keys: {key: 'PageUp', code: 'PageUp', modifiers: ['primary']},
    scope: 'workspace',
    global: true,
  },
  {
    id: 'sidebar.search',
    label: 'Search sessions',
    keys: {key: 'f', code: 'KeyF', modifiers: ['primary', 'shift']},
    scope: 'workspace',
    global: true,
  },
  {
    id: 'keymap.show',
    label: 'Keyboard shortcuts',
    keys: {key: '/', code: 'Slash', modifiers: ['primary']},
    scope: 'workspace',
    global: true,
  },
  {
    id: 'composer.focus',
    label: 'Focus the composer',
    keys: {key: 'l', code: 'KeyL', modifiers: ['primary']},
    scope: 'workspace',
    global: true,
  },
  // Layout commands (dispatched in TileWorkbench including detached windows)
  {
    id: 'palette.toggle',
    label: 'Command palette',
    keys: {key: 'k', code: 'KeyK', modifiers: ['primary']},
    scope: 'layout',
    global: false,
  },
  {
    id: 'panel.catalog',
    label: 'Open tile catalog',
    keys: {key: 'p', code: 'KeyP', modifiers: ['primary', 'shift']},
    scope: 'layout',
    global: false,
  },
  {
    id: 'panel.agents',
    label: 'Open Live Agents',
    keys: {key: 'a', code: 'KeyA', modifiers: ['alt']},
    scope: 'layout',
    global: true,
  },
  {
    id: 'layout.lock.toggle',
    label: 'Lock or unlock tile layout',
    keys: {key: 'l', code: 'KeyL', modifiers: ['primary', 'shift']},
    scope: 'layout',
    global: true,
  },
  {
    id: 'sidebar.toggle',
    label: 'Hide or show sidebar',
    keys: {key: 'b', code: 'KeyB', modifiers: ['primary']},
    scope: 'layout',
    global: true,
  },
  {
    id: 'tile.split.left',
    label: 'Split focused pane left',
    keys: {key: 'ArrowLeft', code: 'ArrowLeft', modifiers: ['primary']},
    scope: 'layout',
    global: false,
  },
  {
    id: 'tile.split.right',
    label: 'Split focused pane right',
    keys: {key: 'ArrowRight', code: 'ArrowRight', modifiers: ['primary']},
    scope: 'layout',
    global: false,
  },
  {
    id: 'tile.split.up',
    label: 'Split focused pane up',
    keys: {key: 'ArrowUp', code: 'ArrowUp', modifiers: ['primary']},
    scope: 'layout',
    global: false,
  },
  {
    id: 'tile.split.down',
    label: 'Split focused pane down',
    keys: {key: 'ArrowDown', code: 'ArrowDown', modifiers: ['primary']},
    scope: 'layout',
    global: false,
  },
  {
    id: 'tile.focus.left',
    label: 'Focus pane to the left',
    keys: {key: 'ArrowLeft', code: 'ArrowLeft', modifiers: ['ctrl', 'alt']},
    scope: 'layout',
    global: true,
  },
  {
    id: 'tile.focus.right',
    label: 'Focus pane to the right',
    keys: {key: 'ArrowRight', code: 'ArrowRight', modifiers: ['ctrl', 'alt']},
    scope: 'layout',
    global: true,
  },
  {
    id: 'tile.focus.up',
    label: 'Focus pane above',
    keys: {key: 'ArrowUp', code: 'ArrowUp', modifiers: ['ctrl', 'alt']},
    scope: 'layout',
    global: true,
  },
  {
    id: 'tile.focus.down',
    label: 'Focus pane below',
    keys: {key: 'ArrowDown', code: 'ArrowDown', modifiers: ['ctrl', 'alt']},
    scope: 'layout',
    global: true,
  },
  // Conversation commands are handled by the visible transcript, in its owner document.
  {
    id: 'conversation.find',
    label: 'Find in conversation',
    keys: {key: 'f', code: 'KeyF', modifiers: ['primary']},
    scope: 'conversation',
    global: true,
  },
] as const satisfies readonly KeymapEntry[];

// Note: Tab / Shift+Tab focus traversal (focus.next / focus.previous) is handled natively by the browser.

export type ShortcutEntry = (typeof KEYMAP)[number];
export type ShortcutId = ShortcutEntry['id'];
export type WorkspaceShortcutId = Extract<ShortcutEntry, {scope: 'workspace'}>['id'];
export type LayoutShortcutId = Extract<ShortcutEntry, {scope: 'layout'}>['id'];

export interface ShortcutDialog {
  getClientRects?(): {readonly length: number};
  matches?(selector: string): boolean;
  readonly parentElement?: ShortcutTarget | null;
}

/** The parts of a DOM document the dialog guard reads; tests supply plain objects. */
export interface ShortcutDocument {
  querySelector?(selector: string): unknown;
  querySelectorAll?(selector: string): ArrayLike<ShortcutDialog>;
}

export interface ShortcutTarget extends ShortcutDocument {
  readonly tagName?: string;
  readonly isContentEditable?: boolean;
  readonly nodeType?: number;
  closest?(selector: string): unknown;
  readonly ownerDocument?: ShortcutDocument | null;
}

export interface ShortcutEvent {
  readonly key: string;
  readonly code?: string;
  readonly ctrlKey: boolean;
  readonly metaKey: boolean;
  readonly shiftKey: boolean;
  readonly altKey: boolean;
  readonly repeat: boolean;
  readonly isComposing: boolean;
  readonly defaultPrevented: boolean;
  readonly keyCode?: number;
  readonly target?: EventTarget | ShortcutTarget | null;
}

export interface MatchShortcutOptions {
  readonly platform?: string;
  readonly dialogOpen?: boolean;
  readonly workspacePage?: ShortcutDialog | null;
  readonly commandPalette?: ShortcutDialog | null;
  /** The compact Sessions picker; only `session.first` passes it, from inside it. */
  readonly sessionsPicker?: ShortcutDialog | null;
}

export function isMacPlatform(platform: string): boolean {
  return /^(?:mac|darwin)/i.test(platform);
}

const keyLabels: Record<string, readonly [other: string, mac: string]> = {
  ArrowUp: ['Up', '↑'],
  ArrowDown: ['Down', '↓'],
  ArrowLeft: ['Left', '←'],
  ArrowRight: ['Right', '→'],
  PageUp: ['PageUp', '⇞'],
  PageDown: ['PageDown', '⇟'],
  Tab: ['Tab', '⇥'],
};

/** Formats a shortcut chord for display in the current platform's notation. */
export function formatShortcut(keys: KeyChord, platform = ''): string {
  const mac = isMacPlatform(platform);
  const ctrl = keys.modifiers.includes('ctrl') || (!mac && keys.modifiers.includes('primary'));
  const alt = keys.modifiers.includes('alt');
  const shift = keys.modifiers.includes('shift');
  const meta = keys.modifiers.includes('meta') || (mac && keys.modifiers.includes('primary'));

  let out = '';
  if (ctrl) out += mac ? '⌃' : 'Ctrl+';
  if (alt) out += mac ? '⌥' : 'Alt+';
  if (shift) out += mac ? '⇧' : 'Shift+';
  if (meta) out += mac ? '⌘' : 'Super+';

  const named = keyLabels[keys.key];
  if (named) return out + (mac ? named[1] : named[0]);
  return out + (keys.key.length === 1 ? keys.key.toUpperCase() : keys.key);
}

// An open popover blocks shortcuts only when it is a modal or picker layer: a native light-dismiss
// popover, or a manual one that is a dialog, menu, listbox, Astryx popover or trigger menu. Open
// popovers that take no input stay out: Astryx's ToastViewport keeps its unlabelled `popover="manual"`
// shell shown for as long as it is mounted, tooltips, and exit copies left `inert` or `aria-hidden`.
const pickerRoles = '[role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"]';
const openPopoverSelector =
  `[popover]:popover-open:is([popover="auto"], [popover=""], ${pickerRoles}, :has(${pickerRoles}), ` +
  '.astryx-popover, .astryx-trigger-menu)' +
  ':not([role="tooltip"], .astryx-tooltip, [inert], [aria-hidden="true"])';
const targetOverlaySelector =
  `${openPopoverSelector}, dialog, [role="dialog"], [role="alertdialog"], .astryx-dialog, .astryx-popover:not(.astryx-tooltip)`;
// Astryx keeps closed popups (e.g. the composer's model and role pickers) in the DOM without any
// attribute marking them closed, so a document match only counts when the element is rendered.
const documentDialogSelector =
  'dialog[open], [role="dialog"]:not([popover]):not([hidden]):not([aria-hidden="true"]), ' +
  '[role="alertdialog"]:not([hidden]):not([aria-hidden="true"]), ' +
  '.astryx-popover:not(.astryx-tooltip):not([hidden]):not([aria-hidden="true"])';
const editableOrTerminalSelector =
  '[contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"], ' +
  '.terminal-output, .terminal-command, [data-terminal], .xterm';

function asShortcutTarget(target: ShortcutEvent['target']): ShortcutTarget | null {
  return target && typeof target === 'object' ? (target as ShortcutTarget) : null;
}

function openDialogIn(doc: ShortcutDocument, ignoredDialog: ShortcutDialog | null | undefined): boolean {
  // Astryx keeps an empty zero-sized layer-root popover open for the whole session, and it may hold
  // closed pickers, so an open popover only counts when it is rendered. A candidate without layout
  // information (a test double) still counts as open. A document that lists no match can still
  // answer a single query.
  const popovers = doc.querySelectorAll?.(openPopoverSelector);
  if (popovers?.length) {
    for (let i = 0; i < popovers.length; i++) {
      if ((popovers[i]!.getClientRects?.().length ?? 1) > 0) return true;
    }
  } else if (doc.querySelector?.(openPopoverSelector)) {
    return true;
  }
  // A candidate without layout information (a test double) counts as open.
  const dialogs = doc.querySelectorAll?.(documentDialogSelector);
  if (!dialogs) return false;
  for (let i = 0; i < dialogs.length; i++) {
    const node = dialogs[i]!;
    if (node !== ignoredDialog && (node.getClientRects?.().length ?? 1) > 0) return true;
  }
  return false;
}

function isDialogOrPickerOpen(
  target: ShortcutEvent['target'],
  ignoredDialog: ShortcutDialog | null | undefined,
): boolean {
  const element = asShortcutTarget(target);
  if (!element) return false;
  const closestOverlay = element.closest?.(targetOverlaySelector);
  if (closestOverlay) {
    if (closestOverlay !== ignoredDialog) return true;
    // Skipping one dialog must not skip an open popover or another overlay above it.
    if (ignoredDialog?.matches?.(openPopoverSelector) || ignoredDialog?.parentElement?.closest?.(targetOverlaySelector)) {
      return true;
    }
  }
  const doc = element.ownerDocument ?? (typeof element.querySelector === 'function' ? element : null);
  return doc ? openDialogIn(doc, ignoredDialog) : false;
}

function isEditableOrTerminalTarget(target: ShortcutEvent['target']): boolean {
  const element = asShortcutTarget(target);
  if (!element) return false;
  const tag = element.tagName?.toUpperCase();
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || element.isContentEditable) {
    return true;
  }
  return typeof element.closest === 'function' && Boolean(element.closest(editableOrTerminalSelector));
}

function matchesChord(event: ShortcutEvent, chord: KeyChord, mac: boolean): boolean {
  const expectedCtrl = chord.modifiers.includes('ctrl') || (!mac && chord.modifiers.includes('primary'));
  const expectedMeta = chord.modifiers.includes('meta') || (mac && chord.modifiers.includes('primary'));
  const expectedAlt = chord.modifiers.includes('alt');
  const expectedShift = chord.modifiers.includes('shift');

  if (
    event.ctrlKey !== expectedCtrl ||
    event.metaKey !== expectedMeta ||
    event.altKey !== expectedAlt ||
    event.shiftKey !== expectedShift
  ) {
    return false;
  }
  if (chord.code && event.code === chord.code) return true;
  if (chord.key.length === 1) return event.key.toLowerCase() === chord.key.toLowerCase();
  return event.key === chord.key;
}

/** Matches a keyboard event against the unified keymap, enforcing composition, dialog, and input/terminal guards. */
export function matchShortcut(event: ShortcutEvent, options: MatchShortcutOptions = {}): ShortcutEntry | null {
  if (event.defaultPrevented || event.repeat || event.isComposing || event.keyCode === 229) {
    return null;
  }
  const mac = isMacPlatform(options.platform ?? '');
  let restrictedTarget: boolean | undefined;
  for (const entry of KEYMAP) {
    if (!matchesChord(event, entry.keys, mac)) continue;
    // The palette chord can close its own dialog, and the first-session chord works in the compact
    // Sessions picker, each only from a target whose nearest overlay is exactly that dialog.
    const exception = entry.id === 'palette.toggle' ? options.commandPalette
      : entry.id === 'session.first' ? options.sessionsPicker : undefined;
    const exceptionDialog = exception && asShortcutTarget(event.target)?.closest?.(targetOverlaySelector) === exception
      ? exception : undefined;
    if (options.dialogOpen && !(entry.id === 'session.first' && exceptionDialog)) return null;
    // macOS Option transforms letter keys into text, e.g. Option+A types å.
    const optionText = mac && event.altKey && !event.ctrlKey && !event.metaKey &&
      entry.keys.key.length === 1 && event.key.toLowerCase() !== entry.keys.key;
    if (!exceptionDialog && (!entry.global || optionText) &&
      (restrictedTarget ??= isEditableOrTerminalTarget(event.target))) continue;
    const ignoredDialog = entry.id === 'composer.focus' ? options.workspacePage : exceptionDialog;
    return isDialogOrPickerOpen(event.target, ignoredDialog) ? null : entry;
  }
  return null;
}

const namedKeys: Readonly<Record<string, readonly [key: string, code: string]>> = {
  enter: ['Enter', 'Enter'], tab: ['Tab', 'Tab'], space: [' ', 'Space'], escape: ['Escape', 'Escape'],
  backspace: ['Backspace', 'Backspace'], delete: ['Delete', 'Delete'],
  up: ['ArrowUp', 'ArrowUp'], down: ['ArrowDown', 'ArrowDown'], left: ['ArrowLeft', 'ArrowLeft'], right: ['ArrowRight', 'ArrowRight'],
  home: ['Home', 'Home'], end: ['End', 'End'], pageup: ['PageUp', 'PageUp'], pagedown: ['PageDown', 'PageDown'],
  ...Object.fromEntries(Array.from({length: 12}, (_, i) => [`f${i + 1}`, [`F${i + 1}`, `F${i + 1}`]])),
};
const modifierNames: Readonly<Record<string, KeyModifier>> = {
  ctrl: 'ctrl', shift: 'shift', alt: 'alt', cmd: 'meta', super: 'meta', logo: 'meta', primary: 'primary',
};

/** Parses a profile button shortcut such as `ctrl+shift+r` with the Rust app's key names. */
export function parseShortcut(text: string): KeyChord | null {
  const parts = text.split('+').map(part => part.trim());
  const last = parts.pop();
  if (!last) return null;
  const modifiers: KeyModifier[] = [];
  for (const part of parts) {
    const modifier = modifierNames[part.toLowerCase()];
    if (!modifier) return null;
    if (!modifiers.includes(modifier)) modifiers.push(modifier);
  }
  const named = namedKeys[last.toLowerCase()];
  if (named) return {key: named[0], code: named[1], modifiers};
  if ([...last].length !== 1) return null;
  const key = last.toLowerCase();
  const code = /^[a-z]$/.test(key) ? `Key${key.toUpperCase()}` : /^[0-9]$/.test(key) ? `Digit${key}` : undefined;
  return code ? {key, code, modifiers} : {key, modifiers};
}

function chordModifiers(chord: KeyChord, mac: boolean): string {
  const resolved = chord.modifiers.map(modifier => modifier === 'primary' ? mac ? 'meta' : 'ctrl' : modifier);
  return [...new Set(resolved)].sort().join('+');
}

/** Whether two chords press the same keys on this platform. */
export function sameShortcut(a: KeyChord, b: KeyChord, platform = ''): boolean {
  const mac = isMacPlatform(platform);
  return chordModifiers(a, mac) === chordModifiers(b, mac) &&
    (a.code && b.code ? a.code === b.code : a.key.toLowerCase() === b.key.toLowerCase());
}

/** The built-in shortcut that already uses `chord`, if any; built-ins win over profile buttons. */
export function builtinShortcutFor(chord: KeyChord, platform = ''): ShortcutEntry | undefined {
  return KEYMAP.find(entry => sameShortcut(entry.keys, chord, platform));
}

/**
 * Matches profile button shortcuts with the same guards as `matchShortcut`. A chord with
 * Ctrl, Alt or the platform key also fires in text inputs; a bare or Shift chord does not.
 */
export function matchCustomShortcut<T>(
  event: ShortcutEvent,
  bindings: readonly {readonly keys: KeyChord; readonly value: T}[],
  options: MatchShortcutOptions = {},
): T | null {
  if (event.defaultPrevented || event.repeat || event.isComposing || event.keyCode === 229) return null;
  const mac = isMacPlatform(options.platform ?? '');
  if (KEYMAP.some(entry => matchesChord(event, entry.keys, mac))) return null;
  const binding = bindings.find(candidate => matchesChord(event, candidate.keys, mac));
  if (!binding || options.dialogOpen) return null;
  const global = binding.keys.modifiers.some(modifier => modifier !== 'shift');
  if (!global && isEditableOrTerminalTarget(event.target)) return null;
  return isDialogOrPickerOpen(event.target, undefined) ? null : binding.value;
}
