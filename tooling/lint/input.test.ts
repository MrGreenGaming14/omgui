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
    'desktop/shared/commands.ts': 'const contents = window.webContents; contents.paste(); contents.copy(); contents.cut(); contents.selectAll(); contents.replace(text);',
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

test('editing checks follow WebContents receivers through bindings, casts and indirect calls', () => {
  const path = 'desktop/features/chat/verify/chat.ts';
  const text = [
    'const {webContents: view} = window;',
    'const {paste: run, ["copy"]: clone} = view;',
    '(view.cut as any).call(view);',
    'const select = (view as any).selectAll;',
    'window.webContents["replace"].call(view, text);',
    'const target = view;',
    'target.pasteAndMatchStyle();',
    'target.delete();',
    'target.undo();',
    'target.redo();',
    'function edit(page: Electron.WebContents) { page.replaceMisspelling(word); }',
    'function other(target: Map<string, string>) { target.delete(key); }',
    'location.replace(url); buffer.copy(dest); data.delete(key); history.undo();',
    'const {copy, paste, replace} = options; copy(); paste(); replace(text);',
  ].join('\n');
  const {problems} = scan([path], () => text, {comments: false, input: true, root: '.'});
  assert.deepEqual(problems.map(([, line, message]) => [line, message.split(' ')[1]]), [
    [2, 'copy'], [2, 'paste'], [3, 'cut'], [4, 'selectAll'], [5, 'replace'], [7, 'pasteAndMatchStyle'],
    [8, 'delete'], [9, 'undo'], [10, 'redo'], [11, 'replaceMisspelling'],
  ]);
});

test('CDP command aliases reject input and dynamic commands but allow literal inspection', () => {
  const path = 'desktop/features/chat/verify/chat.ts';
  const text = [
    'const {sendCommand: send} = contents.debugger;',
    'send("Input.dispatchMouseEvent", params);',
    '(cdp.sendCommand as any).call(cdp, "Input.insertText", params);',
    'cdp.sendCommand(command, params);',
    'const invoke = cdp["sendCommand"].bind(cdp);',
    'invoke(`Input.${action}`);',
    'send.apply(cdp, ["Input.dispatchKeyEvent", params]);',
    'send("DOM.getDocument"); invoke("DOM.getBoxModel");',
    'cdp.sendCommand.call(cdp, "Runtime.evaluate" as const, params);',
  ].join('\n');
  const {problems} = scan([path], () => text, {comments: false, input: true, root: '.'});
  assert.deepEqual(problems.map(([, line, message]) => [line, message.split(' ')[1]]), [
    [2, 'Input.dispatchMouseEvent'], [3, 'Input.insertText'], [4, 'sendCommand'], [6, 'sendCommand'],
    [7, 'Input.dispatchKeyEvent'],
  ]);
});

test('input provenance follows workbench helpers, arrays and reassignment, not local names', () => {
  const path = 'desktop/features/chat/verify/chat.ts';
  const text = [
    'const contents = "hi"; contents.replace("h", "H");',
    'function remove(wc: Set<string>, contents: Set<string>) { wc.delete(key); contents.delete(key); }',
    'const page = await readyWorkbench(window); page.paste();',
    'const [, view] = [null, await ui.ready(window)]; view.copy();',
    'let current; { current = window.webContents; } current.cut();',
    'current = new Map(); current.delete(key);',
    'const pair = [page, cdp.sendCommand]; let command;',
    '[current, command] = pair; current.undo();',
    'Reflect.apply(command, cdp, ["Input.insertText", params]);',
    'command = cdp.sendCommand; command("Input.dispatchMouseEvent");',
    '({webContents: current} = window); current.redo();',
    'const inspect = cdp.sendCommand.bind(cdp, "DOM.getDocument"); inspect();',
    'Reflect.apply(cdp.sendCommand, cdp, ["DOM.getDocument"]);',
    'Reflect.apply(cdp.sendCommand, cdp, args);',
  ].join('\n');
  const {problems} = scan([path], () => text, {comments: false, input: true, root: '.'});
  assert.deepEqual(problems.map(([, line, message]) => [line, message.split(' ')[1]]), [
    [3, 'paste'], [4, 'copy'], [5, 'cut'], [8, 'undo'], [9, 'Input.insertText'],
    [10, 'Input.dispatchMouseEvent'], [11, 'redo'], [14, 'sendCommand'],
  ]);
});

test('scenario traversal resolves relative URLs and createRequire helpers outside verification roots', () => {
  const files: Record<string, string> = {
    'desktop/features/chat/verify/chat.mjs': 'import "../../../shared/start.mjs";',
    'desktop/shared/start.mjs': [
      'import {createRequire as loader} from "node:module";',
      'const load = loader(import.meta.url);',
      'load("./required.cjs");',
      'createRequire(import.meta.url)("./direct.cjs");',
      'new URL("helper.mjs?query", import.meta.url);',
      'new URL("https://example.org/remote.mjs", import.meta.url);',
      'import "package.mjs";',
    ].join('\n'),
    'desktop/shared/direct.cjs': 'window.webContents.paste();',
    'desktop/shared/helper.mjs': 'window.webContents.undo();',
    'desktop/shared/required.cjs': 'window.webContents.redo();',
    'desktop/shared/package.mjs': 'window.webContents.copy();',
    'desktop/shared/remote.mjs': 'window.webContents.cut();',
  };
  const {problems} = scan(Object.keys(files), path => files[path], {comments: false, input: true, root: '.'});
  assert.deepEqual(problems.map(([path]) => path), [
    'desktop/shared/direct.cjs', 'desktop/shared/helper.mjs', 'desktop/shared/required.cjs',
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
