import assert from 'node:assert/strict';
import {test} from 'node:test';
import {isLayoutLockShortcut, isMacPlatform, type LayoutLockShortcutEvent} from './shortcut';

function keyEvent(overrides: Partial<LayoutLockShortcutEvent> = {}): LayoutLockShortcutEvent {
  return {
    key: 'L',
    code: 'KeyL',
    ctrlKey: false,
    metaKey: false,
    shiftKey: true,
    altKey: false,
    repeat: false,
    isComposing: false,
    defaultPrevented: false,
    ...overrides,
  };
}

test('isMacPlatform recognizes macOS platform strings only', () => {
  for (const platform of ['MacIntel', 'MacPPC', 'Mac68K', 'Macintosh', 'macOS', 'darwin']) {
    assert.equal(isMacPlatform(platform), true, platform);
  }
  for (const platform of ['Win32', 'Linux x86_64', 'Linux armv8l', '']) {
    assert.equal(isMacPlatform(platform), false, platform);
  }
});

test('matches Ctrl+Shift+L on non-macOS and Cmd+Shift+L on macOS', () => {
  for (const platform of ['Win32', 'Linux x86_64', '']) {
    assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true}), platform), true, `${platform} KeyL/L`);
    assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true, key: 'l'}), platform), true, `${platform} KeyL/l`);
    assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true, code: '', key: 'l'}), platform), true, `${platform} lowercase l`);
    assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true, code: '', key: 'L'}), platform), true, `${platform} uppercase L`);
    assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true, code: 'KeyL', key: 'д'}), platform), true, `${platform} non-Latin KeyL`);
  }

  for (const platform of ['MacIntel', 'Macintosh', 'darwin']) {
    assert.equal(isLayoutLockShortcut(keyEvent({metaKey: true}), platform), true, `${platform} KeyL/L`);
    assert.equal(isLayoutLockShortcut(keyEvent({metaKey: true, key: 'l'}), platform), true, `${platform} KeyL/l`);
    assert.equal(isLayoutLockShortcut(keyEvent({metaKey: true, code: '', key: 'l'}), platform), true, `${platform} lowercase l`);
  }
});

test('rejects wrong modifiers, wrong keys, and ignored event states', () => {
  // Wrong platform modifier or missing/extra modifiers
  assert.equal(isLayoutLockShortcut(keyEvent({metaKey: true}), 'Win32'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({metaKey: true}), 'Linux x86_64'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true}), 'MacIntel'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true, metaKey: true}), 'Win32'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true, metaKey: true}), 'MacIntel'), false);
  assert.equal(isLayoutLockShortcut(keyEvent(), 'Win32'), false);
  assert.equal(isLayoutLockShortcut(keyEvent(), 'MacIntel'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true, shiftKey: false}), 'Win32'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({metaKey: true, shiftKey: false}), 'MacIntel'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true, altKey: true}), 'Win32'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({metaKey: true, altKey: true}), 'MacIntel'), false);

  // Ignored states
  assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true, repeat: true}), 'Win32'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true, isComposing: true}), 'Win32'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true, defaultPrevented: true}), 'Win32'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({metaKey: true, repeat: true}), 'MacIntel'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({metaKey: true, isComposing: true}), 'MacIntel'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({metaKey: true, defaultPrevented: true}), 'MacIntel'), false);

  // Nonmatching keys
  assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true, code: 'KeyK', key: 'K'}), 'Win32'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({metaKey: true, code: 'KeyK', key: 'k'}), 'MacIntel'), false);
  assert.equal(isLayoutLockShortcut(keyEvent({ctrlKey: true, code: 'Enter', key: 'Enter'}), 'Win32'), false);
});
