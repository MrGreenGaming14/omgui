import assert from 'node:assert/strict';
import {once} from 'node:events';
import {mkdir, writeFile} from 'node:fs/promises';
import {dirname, extname} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
import {appData, renderer} from './isolation.mjs';

export async function waitFor(check, describe, timeout = 5_000) {
  const deadline = performance.now() + timeout;
  while (performance.now() < deadline) {
    const result = await check();
    if (result) return result;
    await delay(25);
  }
  assert.fail(await describe());
}

async function inPage(action, args, input) {
  const visible = element => element?.getClientRects().length > 0 &&
    getComputedStyle(element).visibility === 'visible' && !element.closest('[aria-hidden="true"], [inert]');
  const name = element => (element.getAttribute('aria-label') ?? element.innerText).trim();
  const nav = [...document.querySelectorAll(':is(nav, [role="navigation"])[aria-label="Sessions"]')].find(visible);
  const notes = [...document.querySelectorAll('section[aria-label="Project notes"]')].find(visible);
  const dialog = document.querySelector('dialog[open][aria-label="Sessions"]');
  const attachmentDialog = document.querySelector('dialog[open][aria-label="Attach files"]');
  const notesCloseDialog = document.querySelector('dialog[open][aria-label="Unsaved project notes"]');
  const projectDialog = document.querySelector('dialog[open][aria-label="Projects"]');
  const settings = document.querySelector('dialog[open][aria-label="Settings"]');
  const resetDialog = document.querySelector('dialog[open][aria-label="Reset layout?"]');
  const menu = document.querySelector('.tile-popover:popover-open');
  const commandPalette = document.querySelector('dialog[open][aria-label="Command palette"]');
  const tileCatalog = document.querySelector('dialog[open][aria-label="Tile catalog"]');
  const main = [...document.querySelectorAll('main, [role="main"]')].find(visible);
  const button = (title, scope = document) => [...(scope?.querySelectorAll('button') ?? [])]
    .find(element => visible(element) && name(element) === title);
  const author = document.querySelector('dialog[open][aria-label="User tiles"]');
  const settingsField = title => [...(settings?.querySelectorAll('label') ?? [])].find(label =>
    [...label.childNodes].filter(node => node !== label.control).map(node => node.textContent).join('').trim() === title)?.control;
  const field = label => [...(author?.querySelectorAll('input, textarea') ?? [])].find(element =>
    (element.getAttribute('aria-label') ?? [...element.labels].flatMap(node => [...node.childNodes])
      .filter(node => node !== element).map(node => node.textContent).join(' ')).trim() === label);
  const composer = [...document.querySelectorAll('textarea[aria-label="Message"]')].find(visible);
  const harness = main?.querySelector('.composer-harness [role="combobox"]');
  const sessionPicker = title => [...(main?.querySelectorAll('.composer-area label') ?? [])]
    .find(label => label.textContent.trim() === title)?.control;
  const transcript = main?.querySelector('[role="log"][aria-label="Transcript"]');
  const hasMessage = text => visible(transcript) && transcript.innerText.includes(text);
  const headingIs = title => [...(main?.querySelectorAll('h1, [role="heading"][aria-level="1"]') ?? [])]
    .some(element => visible(element) && name(element) === title);
  const ready = element => visible(element) && !element.matches(':disabled, [aria-disabled="true"]');
  const tabFor = tile => document.querySelector(`[role="tab"][data-tile="${tile}"]`);
  const paneFor = tile => tabFor(tile)?.closest('[data-pane]');
  const paneIds = () => [...document.querySelectorAll('[data-pane]')].filter(visible).map(pane => pane.dataset.pane);
  const paneRect = tile => {
    const pane = paneFor(tile);
    if (!visible(pane)) return null;
    const {left, right, top, bottom, width, height} = pane.getBoundingClientRect();
    return {left, right, top, bottom, width, height};
  };
  const userTileFor = tile => (document.querySelector(`[data-detached-tile="${tile}"]`) ??
    document.querySelector(`[data-active-tile="${tile}"]`))?.querySelector('.tile-mount');
  const scopedButton = (label, region) => {
    const scope = region === null ? document : (typeof region === 'string' ? page[region] :
      region.userTile ? userTileFor(region.userTile) : paneFor(region.pane)) ?? null;
    return button(label, scope);
  };
  let stable, hitPoint;
  const point = (target, coordinates) => {
    if (!ready(target)) return null;
    if (!coordinates) target.scrollIntoView({block: 'nearest', inline: 'nearest', behavior: 'instant'});
    const measure = coordinates ?? (({left, right, top, bottom}) => ({
      x: (Math.max(0, left) + Math.min(innerWidth, right)) / 2,
      y: (Math.max(0, top) + Math.min(innerHeight, bottom)) / 2,
    }));
    const location = measure(target.getBoundingClientRect());
    if (!location) return null;
    const x = Math.round(location.x), y = Math.round(location.y);
    if (!target.contains(document.elementFromPoint(x, y))) return null;
    stable = () => {
      if (!ready(target)) return false;
      const next = measure(target.getBoundingClientRect());
      return next && Math.round(next.x) === x && Math.round(next.y) === y && target.contains(document.elementFromPoint(x, y));
    };
    return hitPoint = {x, y};
  };
  if (input && !document.hasFocus()) return null;
  const page = {attachmentDialog, author, button, commandPalette, composer, dialog, field, harness, hasMessage, headingIs, main, menu, name, nav,
    notes, notesCloseDialog, paneFor, paneIds, paneRect, point, projectDialog, ready, resetDialog, sessionPicker, settings, settingsField, tabFor, tileCatalog,
    scopedButton, transcript, userTileFor, visible};
  let result = await action(page, ...args);
  if (input === 'pointer') {
    if (result?.nodeType === Node.ELEMENT_NODE) result = point(result);
    if (!result || result !== hitPoint) return null;
  } else if (input) {
    const target = result;
    const available = input === 'press' ? visible : ready;
    if (target?.nodeType !== Node.ELEMENT_NODE || !available(target)) return null;
    if (input === 'type' && !(target.isContentEditable || target.matches('input, textarea') && !target.readOnly)) return null;
    if (input === 'focus' && document.activeElement !== target) target.focus({preventScroll: true});
    stable = () => available(target) && document.activeElement === target;
    if (!stable()) return null;
    result = true;
  }
  if (!result || !stable) return result;
  const stillReady = () => (!input || document.hasFocus()) && stable();
  return new Promise(resolve => requestAnimationFrame(() => {
    if (!stillReady()) return resolve(null);
    requestAnimationFrame(() => resolve(stillReady() ? result : null));
  }));
}

function runPage(contents, action, args, input) {
  return contents.executeJavaScript(`(${inPage})(${action}, ${JSON.stringify(args)}, ${JSON.stringify(input)})`);
}

export function evaluate(contents, action, ...args) {
  return runPage(contents, action, args);
}

function waitPage(contents, description, action, args, input) {
  return waitFor(() => runPage(contents, action, args, input), async () => {
    const text = await contents.executeJavaScript('document.body.innerText');
    return `Expected ${description}; renderer displayed:\n${text}`;
  });
}

export function expectPage(contents, description, action, ...args) {
  return waitPage(contents, description, action, args);
}

function paint(contents) {
  return evaluate(contents, () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
}

function expectResult(contents, description, {until, args = [], untilArgs = args}) {
  if (until) return expectPage(contents, `the result of ${description}`, until, ...untilArgs);
}

async function afterInput(contents, description, options) {
  if (options.closesWindow) {
    return waitFor(() => contents.isDestroyed(), () => `Expected the window to close after ${description}`);
  }
  if (contents.isDestroyed()) return;
  const frame = contents.mainFrame;
  const {promise, resolve} = Promise.withResolvers();
  contents.once('destroyed', resolve);
  try {
    await Promise.race([paint(contents), promise]);
  } catch (error) {
    if (!contents.isDestroyed() && !frame.isDestroyed() && !frame.detached) throw error;
  } finally {
    contents.removeListener('destroyed', resolve);
  }
  return expectResult(contents, description, options);
}

function pointerTarget(contents, description, locate, {args = []}) {
  return waitPage(contents, `a stable hit target for ${description} in the focused window`, locate, args, 'pointer');
}

function buttonEvent(contents, type, point) {
  contents.sendInputEvent({type, button: 'left', clickCount: 1, ...point});
}

function clickPoint(contents, description, point, options) {
  options.onDispatch?.();
  buttonEvent(contents, 'mouseDown', point);
  buttonEvent(contents, 'mouseUp', point);
  return afterInput(contents, `clicking ${description}`, options);
}

export async function click(contents, description, locate, options = {}) {
  const point = await pointerTarget(contents, description, locate, options);
  return clickPoint(contents, description, point, options);
}

export async function clickRemote(contents, description, call, objectId) {
  const {result, exceptionDetails} = await call('Runtime.callFunctionOn', {
    objectId, functionDeclaration: `function () { return (${inPage})(() => this, [], 'pointer'); }`,
    awaitPromise: true, returnByValue: true,
  });
  if (exceptionDetails) throw new Error(result.description ?? exceptionDetails.text);
  if (!result.value) return false;
  await clickPoint(contents, description, result.value, {});
  return true;
}

export async function hover(contents, description, locate, options = {}) {
  const point = await pointerTarget(contents, description, locate, options);
  contents.sendInputEvent({type: 'mouseMove', ...point});
  return afterInput(contents, `hovering ${description}`, options);
}

export async function drag(contents, description, locate, delta, options = {}) {
  const from = await pointerTarget(contents, description, locate, options);
  contents.sendInputEvent({type: 'mouseMove', ...from});
  const start = await pointerTarget(contents, description, locate, options);
  const to = {x: start.x + delta.x, y: start.y + delta.y};
  buttonEvent(contents, 'mouseDown', start);
  await paint(contents);
  contents.sendInputEvent({type: 'mouseMove', modifiers: ['leftButtonDown'], ...to});
  await paint(contents);
  buttonEvent(contents, 'mouseUp', to);
  return afterInput(contents, `dragging ${description}`, options);
}

export async function wheel(contents, description, locate, {deltaX = 0, deltaY}, options = {}) {
  const connection = contents.debugger;
  const attach = !connection.isAttached();
  if (attach) connection.attach('1.3');
  try {
    const point = await pointerTarget(contents, description, locate, options);
    await connection.sendCommand('Input.dispatchMouseEvent', {type: 'mouseWheel', ...point, deltaX, deltaY});
  } finally {
    if (attach && !contents.isDestroyed() && connection.isAttached()) connection.detach();
  }
  return afterInput(contents, `scrolling ${description}`, options);
}

export async function press(contents, keyCode, {in: locate, description = 'the intended element', args = [],
  modifiers = [], char = keyCode === 'Enter' ? '\r' : undefined, ...options}) {
  const input = keyCode === 'Enter' || keyCode === 'Space' ? 'activate' : 'press';
  await waitPage(contents, `keyboard focus on ${description} before pressing ${keyCode}`, locate, args, input);
  options.onDispatch?.();
  contents.sendInputEvent({type: 'keyDown', keyCode, modifiers});
  if (char !== undefined) contents.sendInputEvent({type: 'char', keyCode: char, modifiers});
  contents.sendInputEvent({type: 'keyUp', keyCode, modifiers});
  return afterInput(contents, `pressing ${keyCode} in ${description}`, {...options, args});
}

export async function type(contents, description, locate, text, options = {}) {
  await waitPage(contents, `keyboard focus on editable ${description}`, locate, options.args ?? [], 'type');
  await contents.insertText(text);
  return afterInput(contents, `typing in ${description}`, options);
}

export async function focusElement(contents, description, locate, options = {}) {
  await waitPage(contents, `keyboard focus on ${description}`, locate, options.args ?? [], 'focus');
  return expectResult(contents, `focusing ${description}`, options);
}

export async function focusWindow(window, options = {}) {
  const contents = window.webContents;
  window.focus();
  contents.focus();
  await waitFor(async () => window.isFocused() && contents.isFocused() &&
    await evaluate(contents, () => document.hasFocus()), () => 'Expected native window and renderer keyboard focus');
  return afterInput(contents, 'focusing the window', options);
}

const selectorTarget = (_, selector) => document.querySelector(selector);
const composerTarget = ({composer}) => composer;
const activeTarget = () => document.activeElement;
const buttonTarget = (page, label, scope) => page.scopedButton(label, scope);
const buttonReady = (page, label, scope) => page.ready(page.scopedButton(label, scope));
const buttonFocused = (page, label, scope) => {
  const target = page.scopedButton(label, scope);
  return page.ready(target) && document.hasFocus() && document.activeElement === target;
};

export async function clickAndType(contents, selector, text, options = {}) {
  await click(contents, selector, selectorTarget, {args: [selector]});
  await type(contents, selector, selectorTarget, text, {
    args: [selector], until: (_, selector, text) => document.querySelector(selector)?.value === text, untilArgs: [selector, text],
  });
  return expectResult(contents, `typing in ${selector}`, options);
}

export function clickButton(contents, title, scope, options = {}) {
  return click(contents, `${JSON.stringify(title)} button`, buttonTarget, {...options, args: [title, scope ?? null]});
}

export function clickTab(contents, tile, options = {}) {
  return click(contents, `${tile} tab`, ({tabFor}, tile) => tabFor(tile), {...options, args: [tile]});
}

export async function focusButtonByKeyboard(contents, title, scope, options = {}) {
  const args = [title, scope ?? null];
  await expectPage(contents, `the ${title} control`, buttonReady, ...args);
  const tabStops = await evaluate(contents, ({visible}) => [...document.querySelectorAll(
    'button, a[href], input, select, textarea, [tabindex]')].filter(visible).length + 2);
  for (let steps = 0; steps <= tabStops; steps++) {
    if (await evaluate(contents, buttonFocused, ...args)) return expectResult(contents, `focusing ${title} by Tab`, options);
    if (steps < tabStops) await press(contents, 'Tab', {in: activeTarget});
  }
  assert.fail(`Could not reach ${title} with Tab`);
}

export async function chooseByKeyboard(contents, title, scope = 'menu', options = {}) {
  await focusButtonByKeyboard(contents, title, scope);
  return press(contents, 'Enter', {...options, in: buttonTarget, description: title, args: [title, scope]});
}

export async function chooseFromPicker(contents, scope, query, label, options = {}) {
  const search = (page, scope) => page[scope]?.querySelector('input');
  await type(contents, `the ${scope} search field`, search, query, {
    args: [scope], until: buttonReady, untilArgs: [label, scope],
  });
  await press(contents, 'Down', {in: search, args: [scope], until: buttonFocused, untilArgs: [label, scope]});
  return press(contents, 'Enter', {...options, in: buttonTarget, description: label, args: [label, scope]});
}

export function resizeBetween(contents, leading, trailing, delta, options = {}) {
  return drag(contents, `the divider between ${leading} and ${trailing}`, ({paneFor}, leading, trailing) => {
    const second = paneFor(trailing);
    if (!second) return null;
    let split = paneFor(leading)?.closest('[data-split]');
    while (split && !split.contains(second)) split = split.parentElement?.closest('[data-split]');
    return [...(split?.querySelectorAll('[role="separator"]') ?? [])]
      .find(element => element.closest('[data-split]') === split);
  }, delta, {...options, args: [leading, trailing]});
}

export async function typeMessage(contents, text, options = {}) {
  await type(contents, 'the Message composer', composerTarget, text, {
    until: ({composer}, value) => composer?.value === value, untilArgs: [text],
  });
  return expectResult(contents, 'typing in the Message composer', options);
}

export async function selectSession(contents, entry, other, {compact = false, expected = entry.reply, title = entry.prompt, ...options} = {}) {
  if (compact) await clickButton(contents, 'Sessions', 'main', {until: ({dialog, nav, visible}) => visible(nav) && visible(dialog) && dialog.contains(nav)});
  await clickButton(contents, title, 'nav', {
    until: ({button, composer, dialog, hasMessage, headingIs, nav, ready, visible}, title, prompt, expected, excluded, compact) =>
      headingIs(title) && hasMessage(prompt) && hasMessage(expected) && !hasMessage(excluded) &&
      document.hasFocus() && ready(composer) && document.activeElement === composer &&
      (compact ? !visible(nav) && !visible(dialog) : nav && button(title, nav)?.getAttribute('aria-current') === 'true'),
    untilArgs: [title, entry.prompt, expected, other.reply, compact],
  });
  return expectResult(contents, `selecting ${title}`, options);
}

export async function viewport(window, width, height, compact) {
  window.setContentSize(width, height);
  await expectPage(window.webContents, `${width}×${height} workspace layout without overflow`,
    ({button, composer, main, nav, transcript, visible}, width, height, compact) => {
      if (innerWidth !== width || innerHeight !== height || document.documentElement.scrollWidth > width) return false;
      if (compact && document.documentElement.scrollHeight > height + 1) return false;
      if (!visible(composer) || !visible(transcript)) return false;
      if (compact ? !visible(button('Sessions', main)) : !visible(nav)) return false;
      const chat = transcript.getBoundingClientRect();
      const input = composer.getBoundingClientRect();
      return chat.width > 0 && chat.height > 0 && chat.left >= 0 && chat.right <= width && chat.bottom <= input.top + 1 &&
        input.left >= 0 && input.right <= width && input.bottom <= height &&
        (compact || nav.getBoundingClientRect().right <= chat.left + 1);
    }, width, height, compact);
}

export async function screenshot(contents, variant, rect) {
  const target = process.env.OMGUI_SCREENSHOT;
  if (!target) return;
  const suffix = extname(target);
  const path = variant ? `${target.slice(0, target.length - suffix.length)}-${variant}${suffix || '.png'}` : target;
  const image = await contents.capturePage(rect);
  assert.ok(!image.isEmpty(), `Chromium returned no screenshot for ${path}`);
  await mkdir(dirname(path), {recursive: true});
  await writeFile(path, image.toPNG());
}

export async function ready(window) {
  const contents = window.webContents;
  await once(contents, 'did-finish-load');
  assert.equal(contents.getURL(), renderer.href);
  window.setContentSize(1280, 800);
  await focusWindow(window);
  return contents;
}

export async function readyWorkbench(window) {
  const contents = await ready(window);
  await expectPage(contents, 'a focused workbench with the Chat toolbar inside the content area', ({visible, tabFor}) => {
    const tab = tabFor('chat');
    if (!document.hasFocus() || innerWidth !== 1280 || innerHeight !== 800 || !visible(tab)) return false;
    const overlay = navigator.windowControlsOverlay;
    return !overlay?.visible || tab.closest('.tile-bar').getBoundingClientRect().right <= overlay.getTitlebarAreaRect().right;
  });
  await paint(contents);
  return contents;
}

export async function traceScrollReversal(contents) {
  await evaluate(contents, ({transcript}) => {
    const chat = transcript.closest('.chat-layout');
    let previous = chat.scrollTop;
    let previousHeight = chat.clientHeight;
    let reversal = 0;
    const sample = () => {
      const {scrollHeight, clientHeight, scrollTop} = chat;
      if (clientHeight === previousHeight) {
        reversal = Math.max(reversal, Math.min(previous, scrollHeight - clientHeight) - scrollTop);
      }
      previousHeight = clientHeight;
      previous = scrollTop;
    };
    chat.addEventListener('scroll', sample);
    window.finishScrollTrace = () => {
      chat.removeEventListener('scroll', sample);
      delete window.finishScrollTrace;
      return reversal;
    };
  });
  return () => evaluate(contents, () => window.finishScrollTrace());
}

export const tileUI = {
  appData, chooseByKeyboard, chooseFromPicker, click, clickAndType, clickButton, clickTab, drag, evaluate, expectPage, focusButtonByKeyboard,
  focusElement, focusWindow, hover, press, resizeBetween, screenshot, selectSession, traceScrollReversal, type, typeMessage, waitFor, wheel,
};
