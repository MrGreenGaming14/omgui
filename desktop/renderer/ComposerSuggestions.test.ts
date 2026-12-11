import assert from 'node:assert/strict';
import {test} from 'node:test';
import {suggestionIndex, suggestionKeyAction, suggestionScrollOffset} from './ComposerSuggestions';

function keyEvent(key: string, overrides: Partial<Parameters<typeof suggestionKeyAction>[0]> = {}) {
  return {key, defaultPrevented: false, altKey: false, ctrlKey: false, metaKey: false, shiftKey: false,
    repeat: false, nativeEvent: {isComposing: false, keyCode: 0}, ...overrides};
}

test('arrow navigation reaches every result and wraps in both directions without discarding repeats', () => {
  const rows = Array.from({length: 73}, (_, index) => ({key: `${index}`, label: `file ${index}`}));
  assert.equal(suggestionKeyAction(keyEvent('ArrowDown', {repeat: true}), 'options'), 'next');
  assert.equal(suggestionKeyAction(keyEvent('ArrowUp', {repeat: true}), 'options'), 'previous');
  let selection: Parameters<typeof suggestionIndex>[2] = null;
  for (let index = 1; index < rows.length; index++) {
    const next: (typeof rows)[number] = rows[suggestionIndex(rows, 'files', selection, 1)];
    assert.equal(next.key, `${index}`);
    selection = {popup: 'files', key: next.key};
  }
  assert.equal(suggestionIndex(rows, 'files', selection, 1), 0);
  assert.equal(suggestionIndex(rows, 'files', null, -1), 72);
});

test('selection follows a key across reorder, but falls back when it disappears or the popup changes', () => {
  const first = {key: 'first', label: 'first'};
  const selected = {key: 'selected', label: 'selected'};
  const selection = {popup: 'commands' as const, key: selected.key};
  assert.equal(suggestionIndex([first, selected], 'commands', selection), 1);
  assert.equal(suggestionIndex([selected, first], 'commands', selection), 0);
  assert.equal(suggestionIndex([first], 'commands', selection), 0);
  assert.equal(suggestionIndex([first, selected], 'files', selection), 0);
  assert.equal(suggestionIndex([], 'commands', selection), -1);
  assert.equal(suggestionIndex([selected], null, selection), -1);
});

test('keydown preserves native modified keys and IME, and does not repeat acceptance or dismissal', () => {
  for (const key of ['Enter', 'Tab', 'Escape', 'ArrowUp', 'ArrowDown']) {
    assert.equal(suggestionKeyAction(keyEvent(key), null), undefined, key);
    for (const flag of ['defaultPrevented', 'ctrlKey', 'shiftKey', 'altKey', 'metaKey'] as const) {
      assert.equal(suggestionKeyAction(keyEvent(key, {[flag]: true}), 'options'), undefined, `${flag} ${key}`);
    }
    assert.equal(suggestionKeyAction(keyEvent(key, {nativeEvent: {isComposing: true, keyCode: 0}}), 'options'), undefined, key);
    assert.equal(suggestionKeyAction(keyEvent(key, {nativeEvent: {isComposing: false, keyCode: 229}}), 'options'), undefined, key);
  }
  assert.equal(suggestionKeyAction(keyEvent('Enter'), 'options'), 'accept');
  assert.equal(suggestionKeyAction(keyEvent('Tab'), 'options'), 'accept');
  assert.equal(suggestionKeyAction(keyEvent('Escape'), 'options'), 'dismiss');
  for (const key of ['Enter', 'Tab', 'Escape']) {
    assert.equal(suggestionKeyAction(keyEvent(key, {repeat: true}), 'options'), 'consume', key);
  }
});

test('a status-only popup dismisses on Escape without claiming editing or focus navigation', () => {
  assert.equal(suggestionKeyAction(keyEvent('Escape'), 'status'), 'dismiss');
  assert.equal(suggestionKeyAction(keyEvent('Escape', {repeat: true}), 'status'), 'consume');
  assert.equal(suggestionKeyAction(keyEvent('Escape', {shiftKey: true}), 'status'), undefined);
  for (const key of ['Enter', 'Tab', 'ArrowUp', 'ArrowDown']) {
    assert.equal(suggestionKeyAction(keyEvent(key), 'status'), undefined, key);
    assert.equal(suggestionKeyAction(keyEvent(key, {repeat: true}), 'status'), undefined, key);
  }
});

test('keyboard scrolling keeps the selected row in view after the popup shrinks', () => {
  assert.equal(suggestionScrollOffset(125, 155, 100, 80), 0);
  assert.equal(suggestionScrollOffset(125, 155, 100, 40), 15);
  assert.equal(suggestionScrollOffset(99.5, 129.5, 100, 40), -1);
  assert.equal(suggestionScrollOffset(160, 190.5, 100, 80), 11);
  // If the available area is shorter than one row, show its start.
  assert.equal(suggestionScrollOffset(125, 155, 100, 18), 25);
  assert.equal(suggestionScrollOffset(125, 155, 100, 0), 0);
});
