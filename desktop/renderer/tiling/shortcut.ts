export interface LayoutLockShortcutEvent {
  readonly key: string;
  readonly code?: string;
  readonly ctrlKey: boolean;
  readonly metaKey: boolean;
  readonly shiftKey: boolean;
  readonly altKey: boolean;
  readonly repeat: boolean;
  readonly isComposing: boolean;
  readonly defaultPrevented: boolean;
}

export function isMacPlatform(platform: string): boolean {
  return /^(?:mac|darwin)/i.test(platform);
}

export function isLayoutLockShortcut(event: LayoutLockShortcutEvent, platform = ''): boolean {
  if (event.defaultPrevented || event.repeat || event.isComposing || event.altKey || !event.shiftKey) {
    return false;
  }
  const mac = isMacPlatform(platform);
  const primary = mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
  if (!primary) return false;
  return event.code === 'KeyL' || event.key.toLowerCase() === 'l';
}
