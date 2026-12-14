import assert from 'node:assert/strict';
import {once} from 'node:events';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {compactChat, historyPrompt, historyReply, historyTurns, liveChat} from './chat-smoke-fixture.mjs';

const historyTitle = historyPrompt(1);
const initialLatest = historyReply(historyTurns);
const totalRows = historyTurns * 2;
const shortDraft = 'Check the north entrance.';
const longDraft = Array.from({length: 30}, (_, line) => `Station draft line ${line + 1}`).join('\n');

export async function seedChat(native, data, root, waitFor) {
  async function turn(id, prompt, reply, rows) {
    await native.send(data, id, prompt);
    let transcript;
    await waitFor(async () => {
      transcript = JSON.parse(await native.transcript(data, id));
      return !transcript.working && transcript.messages.length === rows &&
        transcript.messages.at(-2)?.text === prompt && transcript.messages.at(-1)?.text === reply;
    }, () => `Expected ${rows} journaled chat rows through ${JSON.stringify(reply)}; got ${transcript?.messages.length} through ${JSON.stringify(transcript?.messages.at(-1))}`);
  }

  // Make the history chat most recent so a reload opens its unexpanded tail.
  const compact = await native.startSession(data, 'codex', join(root, 'station'));
  await turn(compact, compactChat.prompt, compactChat.reply, 2);
  const history = await native.startSession(data, 'codex', join(root, 'orchard'));
  for (let index = 1; index <= historyTurns; index++) {
    await turn(history, historyPrompt(index), historyReply(index), index * 2);
  }
}

// Serialized by the dispatcher. Geometry is taken from the scrollport and
// the dock, not from the overflowing ARIA log's full bounding box.
function historyState({button, main, transcript}, {anchor, watchRows, stopWatching} = {}) {
  const scroller = transcript?.closest('.chat-layout');
  if (!scroller?.clientHeight) return null;
  const composer = main.querySelector('.composer-area');
  const readingBounds = () => {
    const bounds = scroller.getBoundingClientRect();
    return {
      left: bounds.left + scroller.clientLeft,
      right: bounds.right,
      top: bounds.top + scroller.clientTop,
      bottom: Math.min(bounds.bottom, composer?.getBoundingClientRect().top ?? bounds.bottom),
    };
  };
  const text = row => row?.textContent.trim();
  const messages = () => [...transcript.querySelectorAll('[data-transcript-message]')];
  const inView = (row, bounds) => {
    const rect = row.getBoundingClientRect();
    return rect.bottom > bounds.top + 1 && rect.top < bounds.bottom - 1;
  };
  const position = (row, bounds) => row && {text: text(row), y: row.getBoundingClientRect().top - bounds.top};
  const earlier = button('Show earlier messages', transcript);

  if (watchRows !== undefined) {
    globalThis.chatSmokeScroll?.stop();
    const probe = {before: null, wheels: [], stop};
    function onScroll(event) {
      if (event.target !== scroller || probe.before || scroller.scrollTop > scroller.clientHeight / 2) return;
      const rows = messages();
      if (rows.length !== watchRows) return;
      const bounds = readingBounds();
      probe.before = position(rows.find(row => inView(row, bounds)), bounds);
    }
    function onWheel(event) {
      if (scroller.contains(event.target)) probe.wheels.push([event.deltaX, event.deltaY, event.deltaMode, event.isTrusted]);
    }
    function stop() {
      document.removeEventListener('scroll', onScroll, true);
      document.removeEventListener('wheel', onWheel, true);
      delete globalThis.chatSmokeScroll;
    }
    // Capture the native scroll position at the edge, before the target's
    // scroll handler prepends. Don't subtract the actual user motion as drift.
    document.addEventListener('scroll', onScroll, {capture: true, passive: true});
    document.addEventListener('wheel', onWheel, {capture: true, passive: true});
    globalThis.chatSmokeScroll = probe;
  }

  const bounds = readingBounds();
  const rows = messages();
  const last = rows.at(-1);
  const lastLine = last?.lastElementChild ?? last;
  const latest = lastLine?.getBoundingClientRect();
  const focused = document.activeElement === transcript;
  const activeEarlier = Boolean(earlier && document.activeElement === earlier);
  let focusPoint;
  for (const row of rows) {
    if (!inView(row, bounds)) continue;
    const rect = row.getBoundingClientRect();
    const x = Math.round((rect.left + rect.right) / 2);
    const y = Math.round((Math.max(rect.top, bounds.top) + Math.min(rect.bottom, bounds.bottom)) / 2);
    if (row.contains(document.elementFromPoint(x, y))) {
      focusPoint = {x, y};
      break;
    }
  }
  const {clientHeight: height, scrollHeight, scrollTop: top} = scroller;
  const max = scrollHeight - height;
  const gutter = bounds.right - bounds.left - scroller.clientWidth;
  const thumbHeight = height * height / scrollHeight;
  const probe = globalThis.chatSmokeScroll;
  const state = {
    count: rows.length, top, max, height, gutter, focused, activeEarlier, earlier: Boolean(earlier), focusPoint,
    busy: transcript.getAttribute('aria-busy') === 'true',
    first: text(rows[0]), last: text(last),
    latestVisible: Boolean(latest && latest.top >= bounds.top - 1 && latest.bottom <= bounds.bottom + 1),
    anchor: position(anchor === undefined ? rows.find(row => inView(row, bounds)) : rows.find(row => text(row) === anchor), bounds),
    point: {x: Math.round((bounds.left + bounds.right - gutter) / 2), y: Math.round(bounds.top + (bounds.bottom - bounds.top) / 3)},
    thumb: max > 0 && gutter >= 3 ? {
      x: Math.floor(bounds.right - gutter / 2),
      y: Math.round(bounds.top + (height - thumbHeight) * top / max + thumbHeight / 2),
      travel: height - thumbHeight,
    } : null,
    before: probe?.before, wheels: probe?.wheels,
  };
  if (stopWatching) probe?.stop();
  return state;
}

function holdRestoreObserver({main}) {
  const Original = window.ResizeObserver;
  const previous = main.querySelector('.chat-layout');
  const gate = {held: false, restore: null};
  globalThis.chatSmokeRestore = gate;
  // Delay one delivery to the new scroller's one-target observer. Other
  // observers (layout/paging/composer) and native input still run as usual.
  window.ResizeObserver = class extends Original {
    targets = new Set();
    observe(target, options) {
      this.targets.add(target);
      super.observe(target, options);
    }
    unobserve(target) {
      this.targets.delete(target);
      super.unobserve(target);
    }
    disconnect() {
      this.targets.clear();
      super.disconnect();
    }
    constructor(callback) {
      super((entries, observer) => {
        if (gate.restore && gate.held === observer) return;
        const [target] = this.targets;
        if (!gate.held && this.targets.size === 1 && target !== previous && target.matches('.chat-layout')) {
          gate.held = observer;
          gate.restore = () => callback(entries, observer);
          window.ResizeObserver = Original;
          return;
        }
        callback(entries, observer);
      });
    }
  };
  gate.release = () => {
    window.ResizeObserver = Original;
    const delivery = gate.restore;
    gate.restore = null;
    delete globalThis.chatSmokeRestore;
    delivery?.();
  };
}

function observeFirstPage(_page, latest) {
  const observer = new MutationObserver(() => {
    const log = document.querySelector('[role="log"][aria-label="Transcript"]');
    const rows = log?.querySelectorAll('[data-transcript-message]');
    if (rows?.length !== 32 || !rows[31].textContent.includes(latest)) return;
    const scroll = log.closest('.chat-layout');
    if (!scroll.clientHeight) return;
    globalThis.chatSmokeFirstPage = {height: scroll.clientHeight, extent: scroll.scrollHeight, top: scroll.scrollTop};
    observer.disconnect();
  });
  observer.observe(document, {childList: true, subtree: true});
}

function compactState({button, composer, main, ready, transcript}, {reply, draft, width, height}) {
  if (!composer || !transcript) return null;
  const scroller = transcript.closest('.chat-layout');
  const toolbar = main.querySelector('[role="group"][aria-label="Chat controls"]');
  const send = button('Send', main);
  const rules = button('Rules', toolbar);
  const palette = button('Command palette', toolbar);
  const marker = [...transcript.querySelectorAll('[data-transcript-message]')].at(-1);
  const rect = element => element?.getBoundingClientRect();
  const screen = box => box && box.width > 0 && box.height > 0 && box.top >= 0 && box.left >= 0 &&
    box.bottom <= height + 1 && box.right <= width + 1;
  const center = box => ({x: Math.round((box.left + box.right) / 2), y: Math.round((box.top + box.bottom) / 2)});
  const hit = (element, box = rect(element)) => {
    if (!screen(box)) return false;
    const {x, y} = center(box);
    return element.contains(document.elementFromPoint(x, y));
  };
  const editor = rect(composer);
  const toolbarRect = rect(toolbar);
  const replyTop = rect(scroller).top;
  const replyBottom = toolbarRect?.top ?? replyTop;
  const range = document.createRange();
  if (marker) range.selectNodeContents(marker);
  const replyLines = [...range.getClientRects()].filter(box => box.width > 0);
  const latest = marker?.textContent.trim() === reply && replyLines.length > 0 && replyLines.every(box =>
    box.top >= replyTop - 1 && box.bottom <= replyBottom + 1 && hit(marker, box));
  const toolbarReady = screen(toolbarRect) && toolbarRect.bottom <= editor.top + 1 &&
    ready(rules) && hit(rules) && ready(palette) && hit(palette) &&
    [...toolbar.querySelectorAll('button, [role="combobox"]')].every(control =>
      screen(rect(control)) && (!ready(control) || hit(control)));
  const editorGutter = composer.offsetWidth - composer.clientWidth;
  const tall = draft.includes('\n');
  return {
    viewport: [innerWidth, innerHeight], latest, toolbar: toolbarReady, valueMatches: composer.value === draft,
    send: screen(rect(send)) && (draft ? ready(send) && hit(send) : !ready(send)),
    editor: hit(composer), editorPoint: center(editor), editorTop: composer.scrollTop,
    overflow: composer.scrollHeight - composer.clientHeight, editorGutter,
    transcriptHeight: replyBottom - replyTop, toolbarHeight: toolbarRect?.height, editorHeight: editor.height,
    scroll: [scroller.scrollTop, scroller.scrollHeight - scroller.clientHeight],
    replyViewport: [replyTop, replyBottom], replyLines: replyLines.map(box => [box.top, box.bottom]),
    pageFits: document.documentElement.scrollWidth <= width && document.documentElement.scrollHeight <= height + 1,
    editorScroll: tall ? editorGutter > 0 && composer.scrollHeight > composer.clientHeight + 4 :
      composer.scrollHeight <= composer.clientHeight + 1,
  };
}

export async function exerciseChat(window, {clickButton, evaluate, expectPage, mouseClick, pressKey, screenshot, traceScrollReversal, typeMessage, waitFor}) {
  const {webContents: contents} = window;
  const cdp = contents.debugger;
  const frames = () => evaluate(contents, () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))));
  const capture = async variant => {
    if (!process.env.OMGUI_SCREENSHOT) return;
    await frames();
    await screenshot(contents, variant);
  };
  const metrics = [];
  const sample = options => evaluate(contents, historyState, options ?? {});
  async function readHistory(reason, accept, options) {
    let state;
    return waitFor(async () => {
      state = await sample(options);
      return state && accept(state) && state;
    }, () => `Expected ${reason}; observed ${JSON.stringify(state)}`);
  }
  const atTail = state => state.max - state.top <= 2 && state.latestVisible;
  async function select(title, latest) {
    const active = ({button, hasMessage, headingIs, nav}, title, latest) =>
      headingIs(title) && hasMessage(latest) && button(title, nav)?.getAttribute('aria-current') === 'true';
    if (!await evaluate(contents, active, title, latest)) {
      await clickButton(contents, title, 'nav');
      await expectPage(contents, `${title} with its journaled reply selected`, active, title, latest);
    }
  }
  const freshTail = () => readHistory('only the latest 32 journal rows at the live edge', state =>
    state.count === 32 && state.earlier && state.last === initialLatest && atTail(state));
  async function reload() {
    const loaded = once(contents, 'did-finish-load');
    contents.reload();
    await loaded;
  }
  const wheel = ({x, y}, deltaY, deltaX = 0) => cdp.sendCommand('Input.dispatchMouseEvent', {type: 'mouseWheel', x, y, deltaX, deltaY});

  async function afterPrepend(label, oldCount, count, before) {
    await readHistory(`${label} to add ${count - oldCount} earlier journal rows`, state => state.count === count);
    await frames();
    const observation = await sample();
    const anchor = before ?? observation.before;
    assert.ok(anchor, `${label} did not reach the history edge before prepending`);
    const after = await sample({anchor: anchor.text, stopWatching: true});
    assert.equal(after.count, count, `${label} must not load multiple pages from one attempt`);
    assert.equal(after.earlier, count < totalRows, `${label}: earlier-messages control availability`);
    assert.ok(after.anchor, `${label} lost the reading row ${anchor.text}`);
    const drift = Math.abs(after.anchor.y - anchor.y);
    assert.ok(drift <= 2, `${label} moved ${anchor.text} by ${drift}px (${anchor.y} → ${after.anchor.y})`);
    metrics.push({input: label, rows: [oldCount, after.count], drift});
    return after;
  }

  async function wheelAtEdge(label, precision, count) {
    const tail = await sample();
    const target = Math.floor(tail.height / 2) + (precision ? 8 : 64);
    assert.ok(tail.top > target, `Need scrollbar travel before ${label}: ${JSON.stringify(tail)}`);
    await wheel(tail.point, target - tail.top);
    const edge = await readHistory(`approach the history edge before ${label} without prepending`, state =>
      state.count === tail.count && Math.abs(state.top - target) <= 2);
    await sample({watchRows: edge.count});
    if (precision) {
      // Pixel-mode fractional deltas with a little diagonal jitter, as from
      // a trackpad; deliberately don't dispatch a synthetic DOM WheelEvent.
      for (let step = 0; step < 6; step++) {
        await wheel(edge.point, -3.25, 0.375);
        await frames();
        if ((await sample()).count !== edge.count) break;
      }
    } else {
      await wheel(edge.point, -112);
    }
    const after = await afterPrepend(label, edge.count, count);
    assert.ok(after.wheels?.some(([x, y, mode, trusted]) => trusted && mode === 0 &&
      (precision ? x > 0 && y < 0 && Math.abs(y % 1) > 0 : y === -112)), `${label} did not deliver the expected trusted wheel input`);
    return after;
  }

  async function focusTranscript() {
    const state = await readHistory('a clickable message in the scrollport', state => state.focusPoint);
    if (!state.focused) mouseClick(contents, state.focusPoint);
    return readHistory('keyboard focus on the transcript', state => state.focused);
  }
  async function tabToEarlier() {
    const before = await focusTranscript();
    pressKey(contents, 'Tab');
    await readHistory('Tab to focus Show earlier messages', state => state.activeEarlier);
    await frames();
    const state = await sample();
    assert.ok(state.activeEarlier && state.top < 1 && state.count === before.count,
      `Tab must reach the top without opening a history page: ${JSON.stringify(state)}`);
    return state;
  }

  async function inputAtTop(label, count, input) {
    const state = await tabToEarlier();
    assert.ok(state.anchor, `${label} needs a visible row at the top`);
    await input(state);
    return afterPrepend(label, state.count, count, state.anchor);
  }

  async function compactDrafts() {
    const resize = async (width, height) => {
      window.setContentSize(width, height);
      await expectPage(contents, `the ${width}×${height} viewport`,
        (_page, width, height) => innerWidth === width && innerHeight === height, width, height);
    };
    const verify = async (name, draft, width, height) => {
      const options = {reply: compactChat.reply, draft, width, height};
      let state;
      await waitFor(async () => {
        state = await evaluate(contents, compactState, options);
        return state?.viewport[0] === width && state.viewport[1] === height && state.editor && state.editorScroll &&
          state.latest && state.toolbar && state.send && state.valueMatches && state.pageFits &&
          state.scroll[1] - state.scroll[0] <= 1;
      }, () => `${name} draft at ${width}×${height} should leave the last reply and every control usable: ${JSON.stringify(state)}`);
      if (draft === longDraft) {
        await wheel(state.editorPoint, state.editorTop > state.overflow / 2 ? -120 : 120);
        await expectPage(contents, 'real wheel input to scroll inside the textarea',
          ({composer}, top) => Math.abs(composer.scrollTop - top) > 4, state.editorTop);
        state = await evaluate(contents, compactState, options);
        assert.ok(state.latest && state.toolbar && state.send && state.valueMatches, 'Scrolling the editor must not lose the reply, controls or draft');
      }
      metrics.push({draft: name, viewport: state.viewport, transcriptHeight: state.transcriptHeight,
        toolbarHeight: state.toolbarHeight, editorHeight: state.editorHeight, editorOverflow: state.overflow,
        editorGutter: state.editorGutter, bottomGap: state.scroll[1] - state.scroll[0]});
      await capture(`chat-${name}-${width}x${height}`);
    };
    await select(compactChat.prompt, compactChat.reply);
    // An instant jump ahead of the follow animation can pass a one-frame
    // visibility check and then scroll the reply back under the composer.
    const finishTrace = await traceScrollReversal(contents);
    for (const [name, draft] of [['empty', ''], ['short', shortDraft], ['long', longDraft]]) {
      await resize(480, 620);
      if (draft) {
        const editor = await expectPage(contents, 'the reachable compact editor', ({composer, point}) => point(composer));
        mouseClick(contents, editor);
        await expectPage(contents, 'the focused composer before editing', ({composer}) => document.activeElement === composer);
        pressKey(contents, 'A', ['control']);
        await expectPage(contents, 'selection of the previous draft before replacing it', ({composer}) =>
          composer.selectionStart === 0 && composer.selectionEnd === composer.value.length);
        await contents.insertText(draft);
      }
      await verify(name, draft, 480, 620);
      await resize(360, 280);
      await verify(name, draft, 360, 280);
    }
    // Resize again without waiting for the intervening follow to settle.
    await resize(480, 620);
    await resize(360, 280);
    await verify('long-rapid', longDraft, 360, 280);
    await resize(480, 620);
    await expectPage(contents, 'all 30 lines of the unsent draft after restoring the original size',
      ({composer}, draft) => composer?.value === draft, longDraft);
    await frames();
    const reversal = await finishTrace();
    assert.ok(reversal <= 1, `Resizing or editing the draft scrolled back ${reversal}px`);
    metrics.push({resizeReversal: reversal});
  }

  cdp.attach('1.3');
  try {
    await waitFor(() => window.isFocused() && contents.isFocused(), () => 'Chat smoke never gained native input focus');
    await select(historyTitle, initialLatest);
    await freshTail();
    const saved = await wheelAtEdge('mouse wheel', false, 64);
    await capture('chat-wheel-anchor');
    await select(compactChat.prompt, compactChat.reply);
    await select(historyTitle, initialLatest);
    const restored = await readHistory('the same reading row and offset after switching sessions', state =>
      state.count === saved.count && Math.abs(state.top - saved.top) <= 2 && state.anchor?.text === saved.anchor.text &&
      Math.abs(state.anchor.y - saved.anchor.y) <= 2);
    metrics.push({input: 'session restore', rows: restored.count, drift: Math.abs(restored.anchor.y - saved.anchor.y)});
    await wheelAtEdge('precision wheel', true, 96);

    const drag = await readHistory('a real vertical scrollbar thumb with upward travel', state => state.thumb && state.top > state.height / 2);
    const {x, y, travel} = drag.thumb;
    const to = Math.round(y - (drag.top - drag.height / 4) * travel / drag.max);
    await sample({watchRows: drag.count});
    contents.sendInputEvent({type: 'mouseMove', x, y});
    contents.sendInputEvent({type: 'mouseDown', x, y, button: 'left', clickCount: 1});
    await frames();
    contents.sendInputEvent({type: 'mouseMove', x, y: to, modifiers: ['leftButtonDown']});
    await frames();
    contents.sendInputEvent({type: 'mouseUp', x, y: to, button: 'left', clickCount: 1});
    await afterPrepend('scrollbar thumb drag', 96, 128);

    await reload();
    await freshTail();
    await inputAtTop('PageUp', 64, () => pressKey(contents, 'PageUp'));
    await inputAtTop('ArrowUp', 96, () => pressKey(contents, 'Up'));
    await inputAtTop('wheel at the top', 128, state => wheel(state.point, -84));
    await inputAtTop('wheel at the top again', totalRows, state => wheel(state.point, -84));

    await reload();
    await freshTail();
    await inputAtTop('Tab then Enter', 64, () => pressKey(contents, 'Enter'));
    await inputAtTop('Tab then Space', 96, () => pressKey(contents, 'Space'));
    await select(compactChat.prompt, compactChat.reply);
    await evaluate(contents, holdRestoreObserver);
    try {
      await select(historyTitle, initialLatest);
      await expectPage(contents, 'the incoming chat waiting for its reading-position restore', () => Boolean(globalThis.chatSmokeRestore?.held));
      await focusTranscript();
      pressKey(contents, 'Home');
      await frames();
      assert.equal((await sample()).count, 96, 'Home must wait while the reading restore is pending');
    } finally {
      await evaluate(contents, () => globalThis.chatSmokeRestore?.release());
    }
    const home = await readHistory('Home during restore to expose all older rows at the true top', state =>
      state.count === totalRows && state.top < 1 && state.first === historyTitle && !state.earlier);
    metrics.push({input: 'Home during restore', rows: [96, home.count], top: home.top});
    await capture('chat-home');

    mouseClick(contents, await expectPage(contents, 'the jump-to-latest control to be clickable', ({main, point}) =>
      point(main.querySelector('.astryx-chat-layout-scroll-button button'))));
    const beforeLive = await readHistory('the live edge on explicit return to latest', atTail);
    mouseClick(contents, await expectPage(contents, 'the live chat composer', ({composer, point}) => point(composer)));
    await typeMessage(contents, liveChat.prompt);
    pressKey(contents, 'Enter');
    const firstLive = await readHistory('the first streamed text in the follow viewport', state =>
      state.busy && state.last?.includes(liveChat.first) && state.max > beforeLive.max && atTail(state));
    await writeFile(join(process.env.OMGUI_SMOKE_ROOT, liveChat.release), '');
    const grownLive = await readHistory('the same streaming reply to follow as its height grows', state =>
      state.busy && state.last?.includes(liveChat.latest) && state.max > firstLive.max && atTail(state));
    await writeFile(join(process.env.OMGUI_SMOKE_ROOT, liveChat.finish), '');
    await readHistory('the completed reply in view at the live edge', state =>
      !state.busy && state.last?.includes(liveChat.latest) && atTail(state));
    metrics.push({input: 'stream follow', scrollExtent: [beforeLive.max, firstLive.max, grownLive.max], bottomGap: grownLive.max - grownLive.top});
    await capture('chat-live');

    // Chromium zoom gives the real scrollport enough CSS pixels for the
    // first 32 rows to fit; observe that first commit before the automatic fill.
    await select(compactChat.prompt, compactChat.reply);
    try {
      contents.setZoomFactor(0.25);
      await expectPage(contents, 'the zoomed-out viewport', () => innerHeight > 2500);
      await evaluate(contents, observeFirstPage, liveChat.latest);
      pressKey(contents, '1', ['control']);
      const initial = await expectPage(contents, 'measure the first 32 rows before filling a tall scrollport', () => globalThis.chatSmokeFirstPage);
      assert.equal(initial.top, 0);
      assert.ok(initial.extent <= initial.height, `The initial page must really have no scroll range: ${JSON.stringify(initial)}`);
      const filled = await readHistory('auto-fill older messages while keeping the live edge', state =>
        state.count > 32 && (state.max > 10 || !state.earlier) && state.latestVisible && state.max - state.top <= 4);
      metrics.push({input: 'no-overflow initial page', rows: [32, filled.count], ...initial, filledScrollRange: filled.max});
      await capture('chat-short-first-page');
    } finally {
      contents.setZoomFactor(1);
    }

    await compactDrafts();
    console.log(`Desktop chat metrics: ${JSON.stringify(metrics)}`);
  } finally {
    cdp.detach();
  }
}
