import {setTimeout as delay} from 'node:timers/promises';
import {click as clickTarget, clickAndType, clickButton, clickRemote, evaluate, expectPage, focusElement, press, type, waitFor} from './ui.mjs';

const actionable = new Set(['button', 'toggleButton', 'tab', 'link', 'menuitem', 'menuitemcheckbox', 'menuitemradio',
  'checkbox', 'radio', 'switch', 'combobox', 'textbox', 'searchbox', 'option', 'slider', 'treeitem', 'listbox', 'disclosureTriangle']);
const flags = new Set(['checked', 'disabled', 'expanded', 'focused', 'selected', 'pressed', 'required', 'readonly', 'busy', 'level']);
const compact = value => typeof value === 'string' ? value.slice(0, 1_000) : value;

export async function debuggerCommand(contents, operation) {
  const connection = contents.debugger;
  if (connection.isAttached()) throw new Error('Renderer debugger is already in use. Close DevTools or wait for the other capture.');
  connection.attach('1.3');
  try {
    return await operation((...args) => connection.sendCommand(...args));
  } finally {
    if (!contents.isDestroyed() && connection.isAttached()) connection.detach();
  }
}

export function snapshot(contents) {
  return debuggerCommand(contents, async call => {
    const {nodes} = await call('Accessibility.getFullAXTree');
    const exposed = [];
    const parents = new Map();
    for (const node of nodes) {
      if (!node.ignored && !['InlineTextBox', 'none'].includes(node.role?.value)) {
        const item = {id: node.nodeId, parent: parents.get(node.parentId) ?? null, role: node.role?.value,
          name: compact(node.name?.value), value: compact(node.value?.value), description: compact(node.description?.value)};
        for (const property of node.properties ?? []) {
          if (flags.has(property.name)) item[property.name] = property.value.value;
        }
        exposed.push(item);
        if (exposed.length === 2_000) return {nodes: exposed, truncated: true};
        parents.set(node.nodeId, node.nodeId);
      } else {
        parents.set(node.nodeId, parents.get(node.parentId));
      }
    }
    return {nodes: exposed, truncated: false};
  });
}

function isClickable() {
  if (!(this instanceof Element) || !this.getClientRects().length || getComputedStyle(this).visibility !== 'visible' ||
      this.closest('[inert], [aria-hidden="true"]') || this.matches(':disabled, [aria-disabled="true"]')) return false;
  this.scrollIntoView({block: 'nearest', inline: 'nearest', behavior: 'instant'});
  const {left, top, right, bottom} = this.getBoundingClientRect();
  const x = Math.round((Math.max(0, left) + Math.min(innerWidth, right)) / 2);
  const y = Math.round((Math.max(0, top) + Math.min(innerHeight, bottom)) / 2);
  return this.contains(document.elementFromPoint(x, y));
}

export function click(contents, name, role) {
  return debuggerCommand(contents, async call => {
    const {root} = await call('DOM.getDocument', {depth: 0});
    const description = `${role ?? 'control'} named ${JSON.stringify(name)}`;
    return waitFor(async () => {
      const {nodes} = await call('Accessibility.queryAXTree', {backendNodeId: root.backendNodeId, accessibleName: name, role});
      const hits = [];
      const frame = contents.mainFrame;
      try {
        for (const node of nodes) {
          const type = node.role?.value;
          if (node.ignored || !node.backendDOMNodeId || (!role && !actionable.has(type))) continue;
          const {object} = await call('DOM.resolveNode', {backendNodeId: node.backendDOMNodeId, objectGroup: 'omgui-click'})
            .catch(error => {
              if (error.message.includes('No node with given id found')) return {};
              throw error;
            });
          if (!object) return null;
          if (!object.objectId) continue;
          const {result} = await call('Runtime.callFunctionOn', {
            objectId: object.objectId, functionDeclaration: isClickable.toString(), returnByValue: true,
          });
          if (result.value) hits.push({id: object.objectId, type});
        }
        if (!hits.length) return null;
        if (hits.length > 1) throw new Error(`Multiple visible controls are named ${JSON.stringify(name)} (${hits.map(hit => hit.type).join(', ')}). Specify a role or narrow the view.`);
        if (await clickRemote(contents, description, call, hits[0].id)) return {clicked: name, role: hits[0].type};
        return null;
      } finally {
        if (!contents.isDestroyed()) {
          try {
            await call('Runtime.releaseObjectGroup', {objectGroup: 'omgui-click'});
          } catch (error) {
            if (!contents.isDestroyed() && !frame.isDestroyed() && !frame.detached) throw error;
          }
        }
      }
    }, () => `No clickable ${description}. Run snapshot to inspect accessible names and roles.`);
  });
}

const modifiers = new Map([['ctrl', 'control'], ['control', 'control'], ['alt', 'alt'], ['shift', 'shift'], ['meta', 'meta'], ['super', 'meta']]);
const keyNames = new Map(['Enter', 'Escape', 'Tab', 'Space', 'Backspace', 'Delete', 'Insert', 'Home', 'End', 'PageUp', 'PageDown',
  'Up', 'Down', 'Left', 'Right'].map(key => [key.toLowerCase(), key]));
for (const direction of ['Up', 'Down', 'Left', 'Right']) keyNames.set(`arrow${direction.toLowerCase()}`, direction);
keyNames.set('esc', 'Escape');
keyNames.set('return', 'Enter');
keyNames.set('plus', '+');

function parseKey(chord) {
  const pieces = chord.split('+');
  const name = pieces.pop().toLowerCase();
  const mods = pieces.map(piece => modifiers.get(piece.toLowerCase()));
  const key = keyNames.get(name) ?? (/^(?:[\x21-\x7e]|f(?:[1-9]|1\d|2[0-4]))$/.test(name) ? name.toUpperCase() : undefined);
  if (!key || mods.includes(undefined) || new Set(mods).size !== mods.length) throw new Error(`Unknown key or modifier in ${JSON.stringify(chord)}. Try Ctrl+Shift+P, Tab, or ArrowDown.`);
  if ((mods.includes('control') || mods.includes('meta')) && ['C', 'V', 'X', 'Insert'].includes(key) ||
      mods.includes('shift') && ['Insert', 'Delete'].includes(key)) throw new Error('System clipboard shortcuts are disabled in the isolated driver. Use composer type to insert text.');
  return {key, mods};
}

const activeTarget = () => document.activeElement;
const composerTarget = ({composer}) => composer;

export async function keys(contents, chords) {
  const parsed = chords.map(parseKey);
  for (const {key, mods} of parsed) await press(contents, key, {in: activeTarget, modifiers: mods});
  return {pressed: chords};
}

export function inspectFocus(contents) {
  return evaluate(contents, () => {
    const element = document.activeElement;
    return element ? {tag: element.tagName.toLowerCase(), role: element.getAttribute('role'),
      name: (element.getAttribute('aria-label') ?? element.innerText ?? '').trim().slice(0, 400),
      value: element.matches('input:not([type="password"]), textarea') ? element.value : undefined,
      selectionStart: element.selectionStart, selectionEnd: element.selectionEnd,
      documentFocused: document.hasFocus()} : null;
  });
}

export function inspectComposer(contents) {
  return evaluate(contents, ({composer, ready}) => composer ? {
    value: composer.value, focused: document.activeElement === composer,
    enabled: ready(composer), selectionStart: composer.selectionStart, selectionEnd: composer.selectionEnd,
  } : null);
}

export async function composerType(contents, text) {
  const {value, start, end} = await focusElement(contents, 'the Message composer', composerTarget, {
    until: ({composer}) => document.activeElement === composer &&
      {value: composer.value, start: composer.selectionStart, end: composer.selectionEnd},
  });
  text = text.replace(/\r\n?/g, '\n');
  const expected = `${value.slice(0, start)}${text}${value.slice(end)}`;
  await type(contents, 'the Message composer at the current selection', ({composer}, value, start, end) =>
    composer?.value === value && composer.selectionStart === start && composer.selectionEnd === end ? composer : null, text, {
    args: [value, start, end], until: ({composer}, value) => composer?.value === value, untilArgs: [expected],
  });
  return inspectComposer(contents);
}

function chatState(contents) {
  return evaluate(contents, ({composer, transcript, visible}) => {
    const alerts = [...document.querySelectorAll('.composer-area .action-error, .chat-status[data-tone="error"]')].filter(visible);
    const status = [...document.querySelectorAll('.chat-status')].find(visible)?.innerText ?? null;
    const busy = transcript?.getAttribute('aria-busy') === 'true' ||
      [...document.querySelectorAll('[aria-label="Interrupt"], [aria-label="Loading conversation…"], [aria-busy="true"]')].some(visible);
    const waiting = [...document.querySelectorAll('.chat-status[data-tone="waiting"]')].some(visible);
    const prompts = transcript?.querySelectorAll('.user-bubble:not(.queued-bubble)');
    return {busy, waiting, status, error: alerts.map(element => element.innerText).filter(Boolean).join('\n') || null,
      draft: composer?.value ?? null, prompts: prompts?.length ?? 0, lastPrompt: prompts?.[prompts.length - 1]?.innerText ?? null,
      text: transcript?.innerText.slice(-1_000) ?? ''};
  });
}

export async function send(contents, text) {
  text = text.replace(/\r\n?/g, '\n');
  const before = await chatState(contents);
  if (before.busy || before.waiting) throw new Error('The selected chat is not idle. Use wait-settle or respond to its pending input.');
  if (before.draft && before.draft !== text) throw new Error('The composer already contains a different draft. Use press Enter to send it, or clear it first.');
  if (!before.draft) await composerType(contents, text);
  await clickButton(contents, 'Send');
  const outcome = await waitFor(async () => {
    const state = await chatState(contents);
    if (state.error && state.error !== before.error) throw new Error(state.error);
    return state.draft === '' && (state.prompts > before.prompts || state.lastPrompt !== before.lastPrompt && state.lastPrompt !== null) ? state : null;
  }, () => 'The message was not accepted. Use snapshot or console to inspect the chat and its model selection.', 10_000);
  return {sent: text, busy: outcome.busy};
}

export async function waitSettle(contents, timeout) {
  let last;
  let since = performance.now();
  return waitFor(async () => {
    const state = await chatState(contents);
    if (state.error) throw new Error(state.error);
    if (state.waiting) throw new Error(`The selected chat needs input${state.status ? `: ${state.status}` : '.'} Use snapshot to inspect it.`);
    const signature = JSON.stringify(state);
    if (signature !== last || state.busy) since = performance.now();
    last = signature;
    return !state.busy && performance.now() - since >= 350 ? {...state, settled: true} : null;
  }, () => `The selected chat did not settle within ${timeout} ms. Use snapshot or console to inspect it.`, timeout);
}

async function showSessions(contents) {
  const opened = ({nav}) => Boolean(nav);
  if (!await evaluate(contents, opened)) await clickButton(contents, 'Sessions', null, {until: opened});
}

export async function sessions(contents, action, label, openProject) {
  if (action === 'new' && label !== undefined) return openProject('chat', label);
  if (action === 'start') {
    await clickButton(contents, 'Start session', null, {
      until: ({button, composer, visible}) => visible(composer) && !button('Start session'),
    });
    return {started: true};
  }
  if (action === 'new') {
    await press(contents, 'N', {in: activeTarget, modifiers: ['control'],
      until: ({headingIs, composer, visible}) => headingIs('New session') && visible(composer)});
    return {draft: true};
  }
  await showSessions(contents);
  if (action === 'list') return expectPage(contents, 'the loaded session history', ({nav, visible, name}) => {
    if (!nav || [...nav.querySelectorAll('[role="status"]')].some(status => status.innerText === 'Loading sessions…')) return null;
    const error = [...nav.querySelectorAll('[role="alert"]')].find(alert => alert.innerText.startsWith('Could not refresh sessions.'));
    if (error) throw new Error(error.innerText);
    return [...nav.querySelectorAll('button.session-row:not([aria-expanded])')].filter(visible)
      .map(row => ({name: name(row), selected: row.getAttribute('aria-current') === 'true'}));
  });
  await clickTarget(contents, `session ${JSON.stringify(label)}`, ({nav, visible, name}, label) => {
    const rows = [...(nav?.querySelectorAll('button.session-row:not([aria-expanded])') ?? [])].filter(row => visible(row) && name(row) === label);
    if (rows.length > 1) throw new Error(`Multiple sessions are named ${JSON.stringify(label)}. Filter the sidebar first.`);
    return rows[0];
  }, {
    args: [label],
    until: ({nav, name, headingIs}, label) => {
      const row = nav?.querySelector('button.session-row[aria-current="true"]');
      return row ? name(row) === label : !nav && headingIs(label);
    },
  });
  return {selected: label};
}

export async function projectUI(contents, action, label, chooseFolder) {
  const projectsOpened = ({projectDialog, visible}) => visible(projectDialog);
  if (!await evaluate(contents, projectsOpened)) {
    if (!await evaluate(contents, ({button, ready}) => ready(button('Projects')))) await sessions(contents, 'new');
    await clickButton(contents, 'Projects', null, {until: projectsOpened});
  }
  if (action === 'open' && label === undefined) return {open: true};
  const current = await evaluate(contents, ({projectDialog}) =>
    projectDialog.querySelector('section[aria-label^="Project "]')?.getAttribute('aria-label').slice(8));
  for (const back of ['← All projects', 'Back to projects']) {
    if (await evaluate(contents, ({button, projectDialog, ready}, label) => ready(button(label, projectDialog)), back)) {
      await clickButton(contents, back, 'projectDialog');
      break;
    }
  }
  const list = await expectPage(contents, 'the loaded projects list', ({projectDialog, visible}, current) => {
    if (!projectDialog?.querySelector('section[aria-label="Projects"]')) return null;
    const error = [...projectDialog.querySelectorAll('[role="alert"]')].find(alert => alert.innerText.startsWith("Can't list projects:"));
    if (error) throw new Error(error.innerText);
    const rows = [...projectDialog.querySelectorAll('.project-summary-row')].filter(visible);
    if (!rows.length && !/No (?:matching )?projects/.test(projectDialog.innerText)) return null;
    const names = rows.map(row => row.querySelector('span span')?.innerText.trim() ?? '').filter(Boolean);
    return current && !names.includes(current) ? null : names;
  }, current);
  if (action === 'list') return list;
  const target = action === 'open' ? label[0].toUpperCase() + label.slice(1) :
    list.includes(label) ? label : list.find(name => name.toLowerCase() === label.toLowerCase());
  if (!target) throw new Error(`No project named ${JSON.stringify(label)}. Use project list to see available projects.`);
  if (action === 'open' && !list.includes(target)) {
    await clickButton(contents, 'New project', 'projectDialog');
    await clickAndType(contents, 'dialog[open][aria-label="Projects"] input[placeholder="Launch plan"]', target);
    await chooseFolder(label, () => clickButton(contents, 'Choose…', 'projectDialog', {
      until: ({button, projectDialog, ready}) => ready(button('Create project', projectDialog)),
    }));
    await clickButton(contents, 'Create project', 'projectDialog');
  } else {
    const button = action === 'chat' ? 'New chat' : 'Open';
    await clickTarget(contents, `the ${target} project (${button})`, ({projectDialog, button}, label, name) => {
      const row = [...(projectDialog?.querySelectorAll('.project-summary-row') ?? [])]
        .find(element => element.querySelector('span span')?.innerText.trim() === label);
      return row && button(name, row);
    }, {args: [target, button]});
  }
  if (action === 'chat') {
    await expectPage(contents, `a new chat draft in ${target}`, ({headingIs, projectDialog}, target) => !projectDialog && headingIs('New session') &&
      document.querySelector('.session-context-project')?.innerText === target, target);
    return {draft: true, project: target};
  }
  await expectPage(contents, `the ${target} project detail`, ({projectDialog}, name) =>
    [...(projectDialog?.querySelectorAll('section') ?? [])].some(section => section.getAttribute('aria-label') === `Project ${name}`), target);
  return {project: target};
}

export async function cpuProfile(contents, duration) {
  return debuggerCommand(contents, async call => {
    await call('Profiler.enable');
    await call('Profiler.start');
    await delay(duration);
    const {profile} = await call('Profiler.stop');
    return profile;
  });
}
