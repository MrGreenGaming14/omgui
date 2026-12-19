import assert from 'node:assert/strict';
import {once} from 'node:events';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {compactChat, historyPrompt, historyReply, historyTurns, liveChat} from '../../../../tooling/driver/fixtures/chat.mjs';

const historyTitle = historyPrompt(1);
const initialLatest = historyReply(historyTurns);
const totalRows = historyTurns * 2;
const shortDraft = 'Check the north entrance.';
const longDraft = Array.from({length: 30}, (_, line) => `Station draft line ${line + 1}`).join('\n');

export async function seedChat(native, data, root, waitFor) {
  async function turn(id, prompt, reply, rows) {
    await native.send({dataDir: data, id, text: prompt});
    let transcript;
    await waitFor(async () => {
      transcript = JSON.parse(await native.transcript(data, id));
      return !transcript.working && transcript.messages.length === rows &&
        transcript.messages.at(-2)?.text === prompt && transcript.messages.at(-1)?.text === reply;
    }, () => `Expected ${rows} journaled chat rows through ${JSON.stringify(reply)}; got ${transcript?.messages.length} through ${JSON.stringify(transcript?.messages.at(-1))}`);
  }

  const compact = await native.startSession(data, 'codex', join(root, 'station'));
  await turn(compact, compactChat.prompt, compactChat.reply, 2);
  const history = await native.startSession(data, 'codex', join(root, 'orchard'));
  for (let index = 1; index <= historyTurns; index++) {
    await turn(history, historyPrompt(index), historyReply(index), index * 2);
  }
}

function historyState({button, main, point, transcript}, {anchor, watchRows, stopWatching, target, count, near, tail, live} = {}) {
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
    document.addEventListener('scroll', onScroll, {capture: true, passive: true});
    document.addEventListener('wheel', onWheel, {capture: true, passive: true});
    globalThis.chatSmokeScroll = probe;
  }

  const bounds = readingBounds();
  const {clientHeight: height, scrollHeight, scrollTop: top} = scroller;
  const max = scrollHeight - height;
  const gutter = bounds.right - bounds.left - scroller.clientWidth;
  const thumbHeight = height * height / scrollHeight;
  if (target === 'wheel') return point(scroller, () => {
    const box = readingBounds();
    return {x: box.left + scroller.clientWidth / 2, y: box.top + (box.bottom - box.top) / 3};
  });
  if (target === 'thumb') return point(scroller, () => {
    const box = readingBounds();
    const height = scroller.clientHeight;
    const thumbHeight = height * height / scroller.scrollHeight;
    const gutter = box.right - box.left - scroller.clientWidth;
    return gutter >= 3 && scroller.scrollHeight > height && {
      x: Math.floor(box.right - gutter / 2),
      y: box.top + (height - thumbHeight) * scroller.scrollTop / (scroller.scrollHeight - height) + thumbHeight / 2,
    };
  });
  const rows = messages();
  if (count !== undefined) return rows.length === count && (near === undefined || Math.abs(top - near) <= 2);
  const last = rows.at(-1);
  const lastLine = last?.lastElementChild ?? last;
  const latest = lastLine?.getBoundingClientRect();
  const focused = document.activeElement === transcript;
  const activeEarlier = Boolean(earlier && document.activeElement === earlier);
  if (target === 'message') {
    for (const row of rows) {
      if (!inView(row, bounds)) continue;
      const hit = point(row, rect => {
        const box = readingBounds();
        return {x: (rect.left + rect.right) / 2, y: (Math.max(rect.top, box.top) + Math.min(rect.bottom, box.bottom)) / 2};
      });
      if (hit) return focused ? 'focused' : hit;
    }
    return null;
  }
  const probe = globalThis.chatSmokeScroll;
  const state = {
    count: rows.length, top, max, height, gutter, focused, activeEarlier, earlier: Boolean(earlier),
    busy: transcript.getAttribute('aria-busy') === 'true',
    first: text(rows[0]), last: text(last),
    latestVisible: Boolean(latest && latest.top >= bounds.top - 1 && latest.bottom <= bounds.bottom + 1),
    anchor: position(anchor === undefined ? rows.find(row => inView(row, bounds)) : rows.find(row => text(row) === anchor), bounds),
    travel: max > 0 && gutter >= 3 ? height - thumbHeight : null,
    before: probe?.before, wheels: probe?.wheels,
  };
  if (stopWatching) probe?.stop();
  if (tail && (max - top > 2 || !state.latestVisible)) return false;
  if (live && !(state.busy && state.last?.includes(live.first) && max > live.previous)) return false;
  return state;
}

function holdRestoreObserver({main}) {
  const Original = window.ResizeObserver;
  const previous = main.querySelector('.chat-layout');
  const gate = {held: false, restore: null};
  globalThis.chatSmokeRestore = gate;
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
    editor: hit(composer), editorTop: composer.scrollTop,
    overflow: composer.scrollHeight - composer.clientHeight, editorGutter,
    transcriptHeight: replyBottom - replyTop, toolbarHeight: toolbarRect?.height, editorHeight: editor.height,
    scroll: [scroller.scrollTop, scroller.scrollHeight - scroller.clientHeight],
    replyViewport: [replyTop, replyBottom], replyLines: replyLines.map(box => [box.top, box.bottom]),
    pageFits: document.documentElement.scrollWidth <= width && document.documentElement.scrollHeight <= height + 1,
    editorScroll: tall ? editorGutter > 0 && composer.scrollHeight > composer.clientHeight + 4 :
      composer.scrollHeight <= composer.clientHeight + 1,
  };
}

export async function exerciseChat(window, {click, clickButton, drag, evaluate, expectPage, press, screenshot, traceScrollReversal, typeMessage, waitFor, wheel}) {
  const {webContents: contents} = window;
  const editor = ({composer}) => composer;
  const log = ({transcript}) => transcript;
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
      await clickButton(contents, title, 'nav', {until: active, untilArgs: [title, latest]});
    }
  }
  const freshTail = () => readHistory('only the latest 32 journal rows at the live edge', state =>
    state.count === 32 && state.earlier && state.last === initialLatest && atTail(state));
  async function reload() {
    const loaded = once(contents, 'did-finish-load');
    contents.reload();
    await loaded;
  }
  const rowsLoaded = count => ({until: historyState, untilArgs: [{count}]});
  const scroll = (deltaY, options, deltaX = 0) => wheel(contents, 'the transcript', historyState,
    {deltaY, deltaX}, {args: [{target: 'wheel'}], ...options});

  async function afterPrepend(label, oldCount, count, before) {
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
    await scroll(target - tail.top, {until: historyState, untilArgs: [{count: tail.count, near: target}]});
    await sample({watchRows: tail.count});
    if (precision) {
      for (let step = 0; step < 6; step++) {
        await scroll(-3.25, undefined, 0.375);
        if ((await sample()).count !== tail.count) break;
      }
      await readHistory(`${label} to add ${count - tail.count} earlier journal rows`, state => state.count === count);
    } else {
      await scroll(-112, rowsLoaded(count));
    }
    const after = await afterPrepend(label, tail.count, count);
    assert.ok(after.wheels?.some(([x, y, mode, trusted]) => trusted && mode === 0 &&
      (precision ? x > 0 && y < 0 && Math.abs(y % 1) > 0 : y === -112)), `${label} did not deliver the expected trusted wheel input`);
    return after;
  }

  async function focusTranscript() {
    const target = await expectPage(contents, 'a clickable message in the scrollport', historyState, {target: 'message'});
    if (target !== 'focused') await click(contents, 'a message in the scrollport', historyState, {
      args: [{target: 'message'}], until: ({transcript}) => document.activeElement === transcript,
    });
    return readHistory('keyboard focus on the transcript', state => state.focused);
  }
  async function tabToEarlier() {
    const before = await focusTranscript();
    await press(contents, 'Tab', {in: log, until: ({button, transcript}) =>
      document.activeElement === button('Show earlier messages', transcript)});
    await frames();
    const state = await sample();
    assert.ok(state.activeEarlier && state.top < 1 && state.count === before.count,
      `Tab must reach the top without opening a history page: ${JSON.stringify(state)}`);
    return state;
  }

  async function inputAtTop(label, count, input) {
    const state = await tabToEarlier();
    assert.ok(state.anchor, `${label} needs a visible row at the top`);
    if (input === 'wheel') await scroll(-84, rowsLoaded(count));
    else await press(contents, input, {in: ({button, transcript}) => button('Show earlier messages', transcript), ...rowsLoaded(count)});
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
        await wheel(contents, 'inside the textarea', editor, {deltaY: state.editorTop > state.overflow / 2 ? -120 : 120},
          {until: ({composer}, top) => Math.abs(composer.scrollTop - top) > 4, untilArgs: [state.editorTop]});
        state = await evaluate(contents, compactState, options);
        assert.ok(state.latest && state.toolbar && state.send && state.valueMatches, 'Scrolling the editor must not lose the reply, controls or draft');
      }
      metrics.push({draft: name, viewport: state.viewport, transcriptHeight: state.transcriptHeight,
        toolbarHeight: state.toolbarHeight, editorHeight: state.editorHeight, editorOverflow: state.overflow,
        editorGutter: state.editorGutter, bottomGap: state.scroll[1] - state.scroll[0]});
      await capture(`chat-${name}-${width}x${height}`);
    };
    await select(compactChat.prompt, compactChat.reply);
    const finishTrace = await traceScrollReversal(contents);
    for (const [name, draft] of [['empty', ''], ['short', shortDraft], ['long', longDraft]]) {
      await resize(480, 620);
      if (draft) {
        await click(contents, 'the compact editor', editor, {until: ({composer}) => document.activeElement === composer});
        await press(contents, 'A', {in: editor, modifiers: ['control'], until: ({composer}) =>
          composer.selectionStart === 0 && composer.selectionEnd === composer.value.length});
        await typeMessage(contents, draft);
      }
      await verify(name, draft, 480, 620);
      await resize(360, 280);
      await verify(name, draft, 360, 280);
    }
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

    const thumb = await readHistory('a real vertical scrollbar thumb with upward travel', state => state.travel && state.top > state.height / 2);
    const y = Math.round((thumb.height / 4 - thumb.top) * thumb.travel / thumb.max);
    await sample({watchRows: thumb.count});
    await drag(contents, 'the vertical scrollbar thumb', historyState, {x: 0, y}, {args: [{target: 'thumb'}], ...rowsLoaded(128)});
    await afterPrepend('scrollbar thumb drag', 96, 128);

    await reload();
    await freshTail();
    await inputAtTop('PageUp', 64, 'PageUp');
    await inputAtTop('ArrowUp', 96, 'Up');
    await inputAtTop('wheel at the top', 128, 'wheel');
    await inputAtTop('wheel at the top again', totalRows, 'wheel');

    await reload();
    await freshTail();
    await inputAtTop('Tab then Enter', 64, 'Enter');
    await inputAtTop('Tab then Space', 96, 'Space');
    await select(compactChat.prompt, compactChat.reply);
    await evaluate(contents, holdRestoreObserver);
    try {
      await select(historyTitle, initialLatest);
      await expectPage(contents, 'the incoming chat waiting for its reading-position restore', () => Boolean(globalThis.chatSmokeRestore?.held));
      await focusTranscript();
      await press(contents, 'Home', {in: log});
      assert.equal((await sample()).count, 96, 'Home must wait while the reading restore is pending');
    } finally {
      await evaluate(contents, () => globalThis.chatSmokeRestore?.release());
    }
    const home = await readHistory('Home during restore to expose all older rows at the true top', state =>
      state.count === totalRows && state.top < 1 && state.first === historyTitle && !state.earlier);
    metrics.push({input: 'Home during restore', rows: [96, home.count], top: home.top});
    await capture('chat-home');

    const beforeLive = await click(contents, 'the jump-to-latest control', ({main}) =>
      main.querySelector('.astryx-chat-layout-scroll-button button'), {until: historyState, untilArgs: [{tail: true}]});
    await click(contents, 'the live chat composer', editor);
    await typeMessage(contents, liveChat.prompt);
    const firstLive = await press(contents, 'Enter', {in: editor, until: historyState,
      untilArgs: [{tail: true, live: {first: liveChat.first, previous: beforeLive.max}}]});
    await writeFile(join(process.env.OMGUI_SMOKE_ROOT, liveChat.release), '');
    const grownLive = await readHistory('the same streaming reply to follow as its height grows', state =>
      state.busy && state.last?.includes(liveChat.latest) && state.max > firstLive.max && atTail(state));
    await writeFile(join(process.env.OMGUI_SMOKE_ROOT, liveChat.finish), '');
    await readHistory('the completed reply in view at the live edge', state =>
      !state.busy && state.last?.includes(liveChat.latest) && atTail(state));
    metrics.push({input: 'stream follow', scrollExtent: [beforeLive.max, firstLive.max, grownLive.max], bottomGap: grownLive.max - grownLive.top});
    await capture('chat-live');

    await select(compactChat.prompt, compactChat.reply);
    try {
      contents.setZoomFactor(0.25);
      await expectPage(contents, 'the zoomed-out viewport', () => innerHeight > 2500);
      await evaluate(contents, observeFirstPage, liveChat.latest);
      const initial = await press(contents, '1', {in: () => document.activeElement, modifiers: ['control'],
        until: () => globalThis.chatSmokeFirstPage});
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
