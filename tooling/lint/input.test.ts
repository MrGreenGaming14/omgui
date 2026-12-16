import assert from 'node:assert/strict';
import {test} from 'node:test';
import {scan} from './scan.ts';

test('verification calls must use synchronized input, including in nested sources', () => {
  const path = 'desktop/features/chat/verify/nested/scenario.mjs';
  const text = [
    'mouseClick (contents, point);',
    'await contents?.insertText(text);',
    '(contents.sendInputEvent)(event);',
    'ui.mouseClick(contents, point);',
    'contents["sendInputEvent"]?.(event);',
    'const saved = contents.sendInputEvent;',
    'const {sendInputEvent: send, insertText} = contents;',
    'contents.sendInputEvent.bind(contents);',
    'contents["insertText"].call(contents, text);',
    'sendInputEvent(event);',
    'insertText(text);',
  ].join('\n');
  const {problems} = scan([path], () => text, {comments: false, input: true, root: '.'});
  assert.deepEqual(problems.map(([, line, message]) => [line, message.split(' ')[1]]), [
    [1, 'mouseClick'], [2, 'insertText'], [3, 'sendInputEvent'], [4, 'mouseClick'], [5, 'sendInputEvent'],
    [6, 'sendInputEvent'], [7, 'insertText'], [7, 'sendInputEvent'], [8, 'sendInputEvent'], [9, 'insertText'],
    [10, 'sendInputEvent'], [11, 'insertText'],
  ]);
});

test('input lint follows shared helpers and checks fixtures without banning string edits or DOM inspection', () => {
  const files: Record<string, string> = {
    'desktop/shared/commands.ts': 'contents.paste(); contents.copy(); contents.cut(); contents.selectAll(); contents.replace(text);',
    'desktop/shared/index.ts': 'export * from "./commands";',
    'desktop/features/chat/verify/chat.mjs': 'import "../../../shared"; import "../../../../tooling/driver/ui.mjs";',
    'tooling/driver/fixtures/nested/item.mjs': [
      'text.replace("before", "after");',
      'cdp.sendCommand("DOM.getDocument");',
      'contents.debugger.sendCommand("Input.dispatchKeyEvent", event);',
    ].join('\n'),
    'tooling/driver/ui.mjs': 'contents.sendInputEvent(event);',
  };
  const {problems} = scan(Object.keys(files), path => files[path], {comments: false, input: true, root: '.'});
  assert.deepEqual(problems.map(([path, line, message]) => [path, line, message.split(' ')[1]]), [
    ...['copy', 'cut', 'paste', 'replace', 'selectAll'].map(name => ['desktop/shared/commands.ts', 1, name]),
    ['tooling/driver/fixtures/nested/item.mjs', 3, 'Input.dispatchKeyEvent'],
  ]);
});

test('input lint ignores data, synchronized calls, and code outside verification', () => {
  const files: Record<string, string> = {
    'desktop/features/chat/verify/chat.mjs': [
      '// mouseClick(contents, point)',
      'const text = "contents.insertText(text)";',
      'await driver.click(contents, "composer", ({composer}) => composer);',
    ].join('\n'),
    'desktop/features/chat/renderer/input.ts': 'contents.insertText(text);',
    'tooling/driver/ui.mjs': 'contents.sendInputEvent(event);',
  };
  assert.deepEqual(scan(Object.keys(files), path => files[path], {comments: false, input: true, root: '.'}).problems, []);
});
