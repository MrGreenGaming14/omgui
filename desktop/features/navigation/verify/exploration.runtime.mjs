import {mkdir, rm} from 'node:fs/promises';
import {join} from 'node:path';
import {protocolLog} from '../../../../tooling/driver/fixtures/codex.mjs';
import {click, keys, snapshot, waitSettle} from '../../../../tooling/driver/interactive-ui.mjs';
import {evaluate, expectPage, focusWindow, readyWorkbench, type} from '../../../../tooling/driver/ui.mjs';

async function shortcuts(contents) {
  await keys(contents, ['Ctrl+/']);
  const dialog = 'dialog[open][aria-label="Keyboard shortcuts"]';
  await expectPage(contents, 'the keyboard shortcut registry', ({visible}, selector) => visible(document.querySelector(selector)), dialog);
  const {nodes} = await snapshot(contents);
  const registered = nodes.filter(node => node.role === 'StaticText' && /^(Ctrl|Alt|Shift|Super)\+/.test(node.name)).map(node => node.name);
  if (!registered.includes('Ctrl+/')) throw new Error('Missing keyboard shortcuts in the accessibility tree');
  await keys(contents, ['Escape']);
  await expectPage(contents, 'the shortcut dialog to close', (_, selector) => !document.querySelector(selector), dialog);
  return ['Tab', 'Shift+Tab', 'Enter', 'Escape', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', ...registered];
}

function mulberry32(seed) {
  return limit => {
    let value = seed += 0x6d2b79f5;
    value = Math.imul(value ^ value >>> 15, value | 1);
    value ^= value + Math.imul(value ^ value >>> 7, value | 61);
    return Math.floor(((value ^ value >>> 14) >>> 0) / 4294967296 * limit);
  };
}

async function act(contents, random, log, chords) {
  const kind = random(3);
  if (kind === 0 && await evaluate(contents, ({ready}) => {
    const target = document.activeElement;
    return ready(target) && (target.isContentEditable || target.matches('textarea:read-write, input:read-write'));
  })) {
    const text = Array.from({length: 1 + random(20)}, () => String.fromCharCode(32 + random(95))).join('');
    log.push({text});
    return type(contents, 'the focused field', () => document.activeElement, text);
  }
  if (kind === 1) {
    const {nodes} = await snapshot(contents);
    const names = nodes.filter(node => node.role === 'button' && !node.disabled && node.name).map(node => node.name);
    const buttons = await evaluate(contents, ({button, ready}, names) => names.filter((name, index) => {
      if (names.indexOf(name) !== index || names.lastIndexOf(name) !== index) return false;
      const target = button(name);
      if (!ready(target)) return false;
      const {x, y, width, height} = target.getBoundingClientRect();
      return target.contains(document.elementFromPoint(x + width / 2, y + height / 2));
    }), names);
    if (buttons.length) {
      const name = buttons[random(buttons.length)];
      log.push({click: name});
      return click(contents, name, 'button');
    }
  }
  const chord = chords[random(chords.length)];
  log.push({chord});
  return keys(contents, [chord]);
}

function settle(contents) {
  return evaluate(contents, () => new Promise(resolve => {
    let quietFrames = 0;
    const observer = new MutationObserver(() => { quietFrames = 0; });
    observer.observe(document.body, {attributes: true, childList: true, characterData: true, subtree: true});
    function frame() {
      if (++quietFrames < 2 || document.querySelector('[aria-busy="true"]')) return requestAnimationFrame(frame);
      observer.disconnect();
      resolve();
    }
    requestAnimationFrame(frame);
  }));
}

export function before({dialog}) {
  dialog.showOpenDialog = async () => ({canceled: true, filePaths: []});
  dialog.showSaveDialog = async () => ({canceled: true, filePath: undefined});
}

export async function verify({root, env, fixture, journal, open}) {
  await fixture();
  for (const seed of [1, 2, 3]) {
    env.OMGUI_EXPLORATION_SEED = String(seed);
    env.XDG_DATA_HOME = join(root, `data-${seed}`);
    await mkdir(env.XDG_DATA_HOME, {mode: 0o700});
    await journal();
    env.OMGUI_INTERACTIVE = '1';
    await open();
    delete env.OMGUI_INTERACTIVE;
    if (seed !== 3) {
      await rm(protocolLog(root));
      await rm(join(root, 'electron'), {recursive: true});
    }
  }
}

export async function run({window}) {
  const seed = Number(process.env.OMGUI_EXPLORATION_SEED);
  const random = mulberry32(seed);
  const contents = window.webContents;
  const log = [];
  const failure = Promise.withResolvers();
  const onConsole = event => {
    if (event.level === 'error') failure.reject(new Error(`${event.sourceId}:${event.lineNumber}: ${event.message}`));
  };
  const onGone = (_event, details) => failure.reject(new Error(`Renderer gone: ${details.reason}`));
  contents.on('console-message', onConsole);
  contents.on('render-process-gone', onGone);
  let step = 0;
  try {
    await Promise.race([readyWorkbench(window), failure.promise]);
    await Promise.race([waitSettle(contents, 2_000), failure.promise]);
    const chords = await Promise.race([shortcuts(contents), failure.promise]);
    await Promise.race([expectPage(contents, 'the renderer CSP to permit the Astryx scroll and layer rules', () =>
      ['style[data-astryx-scroll-anchoring="rule"]', 'style#astryx-layer-slide-rules'].every(selector =>
        document.head.querySelector(selector)?.sheet?.cssRules.length)), failure.promise]);
    for (step = 1; step <= 100; step++) {
      const timer = setTimeout(() => failure.reject(new Error('Window did not settle within 2 s')), 2_000);
      try {
        const exercise = async () => {
          await act(contents, random, log, chords);
          if (!window.isFocused()) await focusWindow(window);
          await settle(contents);
        };
        await Promise.race([exercise(), failure.promise]);
      } finally {
        clearTimeout(timer);
      }
    }
    console.log(`Exploration passed: seed=${seed} actions=${log.length}`);
  } catch (error) {
    throw new Error(`seed=${seed} step=${step}: ${error.message} actions=${JSON.stringify(log)}`, {cause: error});
  } finally {
    contents.off('console-message', onConsole);
    contents.off('render-process-gone', onGone);
  }
}
