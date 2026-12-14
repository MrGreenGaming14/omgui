import assert from 'node:assert/strict';
import {test} from 'node:test';
import {suggestionIndex, suggestionKeyAction, suggestionScrollOffset} from './ComposerSuggestions';

function keyEvent(key: string, overrides: Partial<Parameters<typeof suggestionKeyAction>[0]> = {}) {
  return {key, defaultPrevented: false, altKey: false, ctrlKey: false, metaKey: false, shiftKey: false,
    repeat: false, nativeEvent: {isComposing: false, keyCode: 0}, ...overrides};
}

test('arrow navigation can reach results beyond the old cap and wraps in both directions', () => {
  const rows = Array.from({length: 73}, (_, index) => ({key: `${index}`, label: `file ${index}`}));
  const select = (index: number) => ({popup: 'files' as const, key: rows[index].key});
  assert.equal(suggestionIndex(rows, 'files', select(71), 1), 72);
  assert.equal(suggestionIndex(rows, 'files', select(72), 1), 0);
  assert.equal(suggestionIndex(rows, 'files', select(0), -1), 72);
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

test('popup keys navigate or accept options, but a status-only popup only dismisses', () => {
  for (const [key, action, repeated] of [
    ['Enter', 'accept', 'consume'], ['Tab', 'accept', 'consume'], ['Escape', 'dismiss', 'consume'],
    ['ArrowUp', 'previous', 'previous'], ['ArrowDown', 'next', 'next'],
  ]) {
    assert.equal(suggestionKeyAction(keyEvent(key), 'options'), action, key);
    assert.equal(suggestionKeyAction(keyEvent(key, {repeat: true}), 'options'), repeated, key);
    assert.equal(suggestionKeyAction(keyEvent(key), 'status'), key === 'Escape' ? 'dismiss' : undefined, key);
  }
  assert.equal(suggestionKeyAction(keyEvent('Enter'), null), undefined);
  assert.equal(suggestionKeyAction(keyEvent('Escape', {repeat: true}), 'status'), 'consume');
});

test('popup keys do not intercept native shortcuts, handled events or IME input', () => {
  for (const flag of ['defaultPrevented', 'ctrlKey', 'shiftKey', 'altKey', 'metaKey'] as const) {
    assert.equal(suggestionKeyAction(keyEvent('Enter', {[flag]: true}), 'options'), undefined, flag);
  }
  for (const nativeEvent of [{isComposing: true, keyCode: 0}, {isComposing: false, keyCode: 229}]) {
    assert.equal(suggestionKeyAction(keyEvent('Enter', {nativeEvent}), 'options'), undefined, JSON.stringify(nativeEvent));
  }
  assert.equal(suggestionKeyAction(keyEvent('Escape', {shiftKey: true}), 'status'), undefined);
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
