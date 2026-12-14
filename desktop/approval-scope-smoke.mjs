import assert from 'node:assert/strict';
import {join} from 'node:path';

const first = 'Orchard permission example';
const second = 'Station permission example';
const fullAccess = 'Full access';
const unchanged = 'The default for other existing and future OMP chats is unchanged.';
const existingScope = `Tools can run without asking. For this chat only, from your next message. ${unchanged}`;
const draftScope = `Tools can run without asking. For this new chat only. ${unchanged}`;
const defaultScope = 'The saved OMP default applies to existing and future OMP chats without a chat-specific choice.';

export async function seedApprovalScope(native, data, root) {
  for (const [folder, title] of [['orchard', first], ['station', second]]) {
    // Start without a chat-specific permission so these journals can inherit
    // the saved OMP default. Neither synthetic chat needs to send a prompt.
    const id = await native.startSession(data, 'omp', join(root, folder));
    await native.renameSession(data, id, title);
  }
}

export async function exerciseApprovalScope(contents, {clickButton, evaluate, expectPage, pressKey, screenshot}, relaunch) {
  function permissionIs(value) {
    return expectPage(contents, `Permissions showing ${value} with the menu closed`, ({ready, sessionPicker}, expected) => {
      const control = sessionPicker('Permissions');
      return ready(control) && control.getAttribute('aria-expanded') === 'false' && control.innerText.trim() === expected;
    }, value);
  }

  async function selectSaved(title, value) {
    await clickButton(contents, title, 'nav');
    await expectPage(contents, `the selected saved chat ${title}`, ({button, headingIs, nav}, expected) =>
      headingIs(expected) && button(expected, nav)?.getAttribute('aria-current') === 'true', title);
    await permissionIs(value);
  }

  async function selectDraft(value) {
    pressKey(contents, 'N', ['control']);
    await expectPage(contents, 'the new OMP chat composer', ({composer, harness, headingIs, ready}) =>
      headingIs('New session') && ready(harness) && /^omp$/i.test(harness.innerText.trim()) &&
      ready(composer) && composer.value === '');
    await permissionIs(value);
  }

  // Chromium input is queued independently of the next renderer evaluation.
  const afterInput = () => evaluate(contents,
    () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));

  async function focusPermissions() {
    const tabStops = await expectPage(contents, 'an enabled Permissions picker', ({ready, sessionPicker}) =>
      ready(sessionPicker('Permissions')) && document.querySelectorAll('button, a[href], input, select, textarea, [tabindex]').length + 2);
    for (let steps = 0; steps <= tabStops; steps++) {
      if (await evaluate(contents, ({sessionPicker}) => document.activeElement === sessionPicker('Permissions'))) return;
      if (steps === tabStops) break;
      pressKey(contents, 'Tab');
      await afterInput();
    }
    assert.fail('Could not reach Permissions with Tab');
  }

  function menuIs(selected, active, disclosures = []) {
    return expectPage(contents, `the keyboard-open Permissions list with ${selected} selected and ${active} active` +
      (disclosures.length ? `, showing all of ${disclosures.map(([, copy]) => JSON.stringify(copy)).join(' and ')}` : ''),
    ({ready, sessionPicker, visible}, selected, active, disclosures) => {
      const picker = sessionPicker('Permissions');
      if (!ready(picker) || document.activeElement !== picker || picker.getAttribute('aria-expanded') !== 'true') return false;
      const list = document.getElementById(picker.getAttribute('aria-controls'));
      if (!visible(list) || list.getAttribute('role') !== 'listbox') return false;

      const selectedRow = list.querySelector('[role="option"][aria-selected="true"]');
      const activeRow = document.getElementById(picker.getAttribute('aria-activedescendant'));
      if (!list.contains(activeRow) || activeRow.getAttribute('role') !== 'option' || !ready(activeRow) ||
          activeRow.getAttribute('aria-selected') !== String(selected === active)) return false;
      const textIn = (row, text) => [...(row?.querySelectorAll('span') ?? [])]
        .find(node => !node.childElementCount && node.textContent === text);
      if (!textIn(selectedRow, selected) || !textIn(activeRow, active)) return false;
      if (!disclosures.length) return true;

      // Read the final menu geometry without scrolling any option into view.
      for (let layer = list; layer; layer = layer.parentElement) {
        if (layer.getAnimations().some(animation => animation.playState === 'running' &&
            Number.isFinite(animation.effect?.getComputedTiming().endTime))) return false;
      }
      function fullyVisible(node) {
        if (!visible(node) || !node.checkVisibility({opacityProperty: true})) return false;
        const range = document.createRange();
        range.selectNodeContents(node);
        const lines = [...range.getClientRects()].filter(({width, height}) => width > 0 && height > 0);
        let left = 0, top = 0, right = document.documentElement.clientWidth, bottom = document.documentElement.clientHeight;
        // DOM text and the row's bounds can both look fine while an inner
        // label ellipsizes or a wrapper/scrollport clips the final lines.
        for (let ancestor = node; ancestor; ancestor = ancestor.parentElement) {
          const {display, overflowX, overflowY} = getComputedStyle(ancestor);
          if (display === 'inline' || display === 'contents') continue;
          const clipsX = ancestor === list || overflowX !== 'visible';
          const clipsY = ancestor === list || overflowY !== 'visible';
          if (!clipsX && !clipsY) continue;
          const bounds = ancestor.getBoundingClientRect();
          const x = bounds.left + ancestor.clientLeft;
          const y = bounds.top + ancestor.clientTop;
          if (clipsX) {
            left = Math.max(left, x);
            right = Math.min(right, x + ancestor.clientWidth);
          }
          if (clipsY) {
            top = Math.max(top, y);
            bottom = Math.min(bottom, y + ancestor.clientHeight);
          }
        }
        return lines.length > 0 && lines.every(line => line.left >= left - 1 && line.right <= right + 1 &&
          line.top >= top - 1 && line.bottom <= bottom + 1);
      }
      return disclosures.every(([label, description]) => {
        const row = label === active ? activeRow : selectedRow;
        return fullyVisible(textIn(row, label)) && fullyVisible(textIn(row, description));
      });
    }, selected, active, disclosures);
  }

  async function previewFullAccess(selected, disclosures, variant) {
    pressKey(contents, 'Down');
    await menuIs(selected, selected);
    pressKey(contents, 'End');
    await menuIs(selected, fullAccess, disclosures);
    await screenshot(contents, variant);
  }

  async function chooseFullAccess() {
    pressKey(contents, 'Enter');
    await permissionIs(fullAccess);
  }

  const defaultMode = relaunch ? 'Auto-edit' : 'Ask first';
  await selectSaved(first, relaunch ? fullAccess : defaultMode);
  if (!relaunch) {
    await focusPermissions();
    // Closed typeahead must not commit Full access before showing its scope.
    pressKey(contents, 'F');
    await afterInput();
    await permissionIs(defaultMode);
    await previewFullAccess(defaultMode, [[fullAccess, existingScope]], 'before-full');
    await chooseFullAccess();
  }
  await selectSaved(second, defaultMode);

  await selectDraft(defaultMode);
  const inherited = `Harness default (${defaultMode})`;
  await focusPermissions();
  await previewFullAccess(inherited, [[inherited, defaultScope], [fullAccess, draftScope]], relaunch ? 'relaunch' : 'draft');
  if (relaunch) {
    pressKey(contents, 'Escape');
    await permissionIs(defaultMode);
    return;
  }

  await chooseFullAccess();
  await selectSaved(first, fullAccess);
  await selectSaved(second, defaultMode);
  // Keep the choice on the unsent draft when quitting, so the next process
  // proves the draft choice was not persisted rather than just reset on navigation.
  await selectDraft(fullAccess);
}
