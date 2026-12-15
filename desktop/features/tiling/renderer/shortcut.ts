import {isMacPlatform, matchShortcut, type ShortcutEvent} from '../../../ui/keymap';

export type LayoutLockShortcutEvent = ShortcutEvent;

export {isMacPlatform};

export function isLayoutLockShortcut(event: LayoutLockShortcutEvent, platform = ''): boolean {
  return matchShortcut(event, {platform})?.id === 'layout.lock.toggle';
}
