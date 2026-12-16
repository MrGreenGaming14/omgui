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

function inPage(action, args) {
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
  const ready = element => visible(element) && !element.disabled && element.getAttribute('aria-disabled') !== 'true';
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
  let stable;
  const point = target => {
    if (!ready(target)) return null;
    target.scrollIntoView({block: 'nearest', inline: 'nearest', behavior: 'instant'});
    const rect = target.getBoundingClientRect();
    const x = Math.round(rect.left + rect.width / 2);
    const y = Math.round(rect.top + rect.height / 2);
    if (!target.contains(document.elementFromPoint(x, y))) return null;
    stable = () => {
      const next = target.getBoundingClientRect();
      return ready(target) && Math.round(next.left + next.width / 2) === x &&
        Math.round(next.top + next.height / 2) === y && target.contains(document.elementFromPoint(x, y));
    };
    return {x, y};
  };
  const result = action({attachmentDialog, author, button, commandPalette, composer, dialog, field, harness, hasMessage, headingIs, main, menu, name, nav,
    notes, notesCloseDialog, paneFor, paneIds, paneRect, point, projectDialog, ready, resetDialog, sessionPicker, settings, settingsField, tabFor, tileCatalog,
    transcript, userTileFor, visible}, ...args);
  if (!result || !stable) return result;
  return new Promise(resolve => requestAnimationFrame(() => {
    if (!stable()) return resolve(null);
    requestAnimationFrame(() => resolve(stable() ? result : null));
  }));
}

export function evaluate(contents, action, ...args) {
  return contents.executeJavaScript(`(${inPage})(${action}, ${JSON.stringify(args)})`);
}

export function expectPage(contents, description, action, ...args) {
  return waitFor(() => evaluate(contents, action, ...args), async () => {
    const text = await contents.executeJavaScript('document.body.innerText');
    return `Expected ${description}; renderer displayed:\n${text}`;
  });
}

export function mouseClick(contents, point) {
  contents.sendInputEvent({type: 'mouseDown', button: 'left', clickCount: 1, ...point});
  contents.sendInputEvent({type: 'mouseUp', button: 'left', clickCount: 1, ...point});
}

export async function clickAndType(contents, selector, text) {
  mouseClick(contents, await expectPage(contents, `a clickable ${selector}`, ({point}, selector) =>
    point(document.querySelector(selector)), selector));
  await expectPage(contents, `focus in ${selector}`, (_, selector) =>
    document.hasFocus() && document.activeElement === document.querySelector(selector), selector);
  await contents.insertText(text);
  await expectPage(contents, `typed text in ${selector}`, (_, selector, text) =>
    document.querySelector(selector)?.value === text, selector, text);
}

export async function clickButton(contents, title, scope) {
  const point = await expectPage(contents, `a clickable ${JSON.stringify(title)} button`, (page, label, region) => {
    const target = region === null ? document : (typeof region === 'string' ? page[region] :
      region.userTile ? page.userTileFor(region.userTile) : page.paneFor(region.pane)) ?? null;
    return page.point(page.button(label, target));
  }, title, scope ?? null);
  mouseClick(contents, point);
}

export async function clickTab(contents, tile) {
  mouseClick(contents, await expectPage(contents, `a clickable ${tile} tab`,
    ({point, tabFor}, tile) => point(tabFor(tile)), tile));
}

export function pressKey(contents, keyCode, modifiers = []) {
  contents.sendInputEvent({type: 'keyDown', keyCode, modifiers});
  if (keyCode === 'Enter') contents.sendInputEvent({type: 'char', keyCode: '\r', modifiers});
  contents.sendInputEvent({type: 'keyUp', keyCode, modifiers});
}

export async function focusButtonByKeyboard(contents, title, scope) {
  await expectPage(contents, `the ${title} control`, (page, title, scope) =>
    page.ready(page.button(title, page[scope])), title, scope);
  const tabStops = await evaluate(contents, ({visible}) => [...document.querySelectorAll(
    'button, a[href], input, select, textarea, [tabindex]')].filter(visible).length + 2);
  for (let steps = 0; steps < tabStops; steps++) {
    const focused = await evaluate(contents, (page, title, scope) =>
      document.activeElement === page.button(title, page[scope]), title, scope);
    if (focused) return;
    pressKey(contents, 'Tab');
    await contents.executeJavaScript('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
  }
  assert.fail(`Could not reach ${title} with Tab`);
}

export async function chooseByKeyboard(contents, title, scope = 'menu') {
  await focusButtonByKeyboard(contents, title, scope);
  pressKey(contents, 'Enter');
}

export async function chooseFromPicker(contents, scope, query, label) {
  await expectPage(contents, `the open ${scope} with keyboard focus on its search field`, (page, scope) =>
    page.ready(page[scope]?.querySelector('input')) && document.activeElement === page[scope].querySelector('input'), scope);
  await contents.insertText(query);
  await expectPage(contents, `the filtered ${label} action`, (page, scope, label) =>
    page.ready(page.button(label, page[scope])), scope, label);
  pressKey(contents, 'Down');
  await expectPage(contents, `keyboard focus on ${label}`, (page, scope, label) =>
    document.activeElement === page.button(label, page[scope]), scope, label);
  pressKey(contents, 'Enter');
}

export async function resizeBetween(contents, leading, trailing, delta) {
  const from = await expectPage(contents, `a divider between ${leading} and ${trailing}`,
    ({paneFor, point}, leading, trailing) => {
      const second = paneFor(trailing);
      if (!second) return null;
      let split = paneFor(leading)?.closest('[data-split]');
      while (split && !split.contains(second)) split = split.parentElement?.closest('[data-split]');
      if (!split) return null;
      const separator = [...split.querySelectorAll('[role="separator"]')]
        .find(element => element.closest('[data-split]') === split);
      return point(separator);
    }, leading, trailing);
  contents.sendInputEvent({type: 'mouseMove', ...from});
  contents.sendInputEvent({type: 'mouseDown', button: 'left', clickCount: 1, ...from});
  const to = {x: from.x + delta.x, y: from.y + delta.y};
  contents.sendInputEvent({type: 'mouseMove', modifiers: ['leftButtonDown'], ...to});
  contents.sendInputEvent({type: 'mouseUp', button: 'left', clickCount: 1, ...to});
}

export async function typeMessage(contents, text) {
  await expectPage(contents, 'a focused, enabled Message composer',
    ({composer, ready}) => ready(composer) && document.activeElement === composer);
  await contents.insertText(text);
  await expectPage(contents, 'typed text in the composer', ({composer}, value) => composer.value === value, text);
}

export async function selectSession(contents, entry, other, {compact = false, expected = entry.reply, title = entry.prompt} = {}) {
  if (compact) await clickButton(contents, 'Sessions', 'main');
  await expectPage(contents, `the ${title} sidebar entry`, ({button, dialog, nav, ready, visible}, title, compact) =>
    nav && (!compact || visible(dialog) && dialog.contains(nav)) && ready(button(title, nav)), title, compact);
  await clickButton(contents, title, 'nav');
  await expectPage(contents, `${title} shown with no messages from the other session`,
    ({button, composer, dialog, hasMessage, headingIs, nav, ready, visible}, title, prompt, expected, excluded, compact) =>
      headingIs(title) && hasMessage(prompt) && hasMessage(expected) && !hasMessage(excluded) &&
      ready(composer) && document.activeElement === composer &&
      (compact ? !visible(nav) && !visible(dialog) : nav && button(title, nav)?.getAttribute('aria-current') === 'true'),
    title, entry.prompt, expected, other.reply, compact);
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
  window.focus();
  contents.focus();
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
  await contents.executeJavaScript('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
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
  appData, chooseByKeyboard, clickAndType, clickButton, clickTab, evaluate, expectPage, mouseClick, pressKey, screenshot,
  selectSession, typeMessage, waitFor,
};
