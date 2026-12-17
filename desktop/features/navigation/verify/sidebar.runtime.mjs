import assert from 'node:assert/strict';
import {once} from 'node:events';
import {writeFile} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {addon, appData, renderer} from '../../../../tooling/driver/isolation.mjs';
import {ready, clickButton, clickTab, evaluate, expectPage, focusWindow, hover, press, screenshot, focusButtonByKeyboard, type} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {orchard, protocolLog, station} from '../../../../tooling/driver/fixtures/codex.mjs';

export function before({nativeTheme}) {
  nativeTheme.themeSource = process.argv.includes('--dark') ? 'dark' : 'light';
}

const sidebarFirst = 'Division orchard notes';
const sidebarRecent = `Division station ${'long conversation title with shared words '.repeat(4)}ending in Polaris`;
const sidebarFilename = `division-${'wide-common-filename-prefix-'.repeat(7)}rightmost-extension.txt`;
const sidebarFileText = 'The full filename identifies this saved fixture.\n';

async function exerciseSidebar(window) {
  const contents = window.webContents;
  await once(contents, 'did-finish-load');
  assert.equal(contents.getURL(), renderer.href);
  window.setContentSize(1440, 900);
  await focusWindow(window);

  await expectPage(contents, 'the loaded desktop workspace with keyboard focus',
    ({composer, nav, ready, tabFor, visible}) => innerWidth === 1440 && innerHeight === 900 &&
      document.hasFocus() && ready(nav?.querySelector('input[aria-label="Search sessions"]')) &&
      visible(tabFor('sidebar')) && !!nav?.querySelector('button[aria-current="true"]') &&
      visible(composer) && document.activeElement === composer);

  const afterPaint = () => evaluate(contents, () =>
    new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))));
  const captureSidebar = async variant => {
    if (!process.env.OMGUI_SCREENSHOT) return;
    await afterPaint();
    await screenshot(contents, variant);
  };

  const activeSession = ({button, composer, headingIs, nav}, title, focusComposer) =>
    headingIs(title) && button(title, nav)?.getAttribute('aria-current') === 'true' &&
    (!focusComposer || document.hasFocus() && document.activeElement === composer);
  const searchField = ({nav}) => nav?.querySelector('input[type="search"][aria-label="Search sessions"]');
  const searchFocused = ({dialog, nav}, value, compact, selected) => {
    const search = nav?.querySelector('input[type="search"][aria-label="Search sessions"]');
    return search && document.hasFocus() && document.activeElement === search && (!compact || dialog?.contains(search)) &&
      search.value === value && (!selected || search.selectionStart === 0 && search.selectionEnd === value.length);
  };
  const openSearch = (value, compact = false) => press(contents, 'F', {
    in: () => document.activeElement, modifiers: ['control', 'shift'], until: searchFocused, untilArgs: [value, compact, true],
  });
  const filterSessions = () => type(contents, 'session search', searchField, 'division', {
    until: searchFocused, untilArgs: ['division'],
  });
  const tooltipShown = (title, beforeSelection) => expectPage(contents, `the full ${title} in a visible tooltip`,
    ({button, nav, visible}, title, beforeSelection) => {
      const tooltip = [...document.querySelectorAll('[role="tooltip"]:popover-open')]
        .find(tip => visible(tip) && tip.textContent.trim() === title);
      const stillUnselected = beforeSelection === 'session'
        ? button(title, nav)?.getAttribute('aria-current') !== 'true'
        : !document.querySelector('[aria-label="File preview"]');
      return !!tooltip && stillUnselected && Number(getComputedStyle(tooltip).opacity) > 0 &&
        !tooltip.getAnimations({subtree: true}).some(animation => animation.pending || animation.playState === 'running');
    }, title, beforeSelection);
  const parkPointer = async (title, scope) => {
    const corner = {x: 4, y: 4};
    await hover(contents, 'the corner off the disclosure row', ({point}, corner) =>
      point(document.elementFromPoint(corner.x, corner.y), () => corner), {
      args: [corner], untilArgs: [title, scope, corner],
      until: (page, title, scope, {x, y}) =>
        document.elementFromPoint(x, y)?.matches(':hover') && !page.button(title, page[scope])?.matches(':hover'),
    });
  };
  const checkDisclosure = async (title, scope, kind) => {
    await parkPointer(title, scope);
    const ellipsis = async (page, title, scope, hovered) => {
      const row = page.button(title, page[scope]);
      if (!page.ready(row)) return null;
      const label = [...row.querySelectorAll('*')].findLast(label => {
        if (label.textContent.trim() !== title || label.clientWidth <= 0 || label.scrollWidth <= label.clientWidth) return false;
        const style = getComputedStyle(label);
        return style.textOverflow === 'ellipsis' && ['clip', 'hidden'].includes(style.overflowX) &&
          style.whiteSpace === 'nowrap';
      });
      const point = page.point(label);
      if (!point) return null;
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const hit = document.elementFromPoint(point.x, point.y);
      return label.clientWidth > 0 && label.scrollWidth > label.clientWidth && label.contains(hit) &&
        (!hovered || row.contains(hit) && hit.matches(':hover')) && point;
    };
    await hover(contents, `a reachable one-line ellipsis on the long ${kind} row`, ellipsis, {
      args: [title, scope], until: ellipsis, untilArgs: [title, scope, true],
    });
    await tooltipShown(title, kind);
    await captureSidebar(`sidebar-${kind}-hover`);
    await parkPointer(title, scope);
    await expectPage(contents, `the ${kind} tooltip to dismiss before keyboard focus`, (_page, title) =>
      ![...document.querySelectorAll('[role="tooltip"]:popover-open')].some(tip => tip.textContent.trim() === title), title);
    await focusButtonByKeyboard(contents, title, scope);
    await expectPage(contents, `visible keyboard focus on the ${kind} row`, (page, title, scope) => {
      const row = page.button(title, page[scope]);
      return document.hasFocus() && document.activeElement === row && row.matches(':focus-visible');
    }, title, scope);
    await tooltipShown(title, kind);
    await captureSidebar(`sidebar-${kind}-focus`);
  };

  await openSearch('');
  await filterSessions();
  await clickButton(contents, sidebarFirst, 'nav', {until: activeSession, untilArgs: [sidebarFirst, true]});
  await expectPage(contents, 'the long title in Recents without a status', ({button, nav}, title) => {
    const row = button(title, nav?.querySelector('[aria-label="Recents"]'));
    return !!row && !row.getAttribute('aria-description');
  }, sidebarRecent);
  await checkDisclosure(sidebarRecent, 'nav', 'session');

  await openSearch('division');
  await press(contents, 'Tab', {in: searchField, modifiers: ['control'], until: activeSession, untilArgs: [sidebarRecent, true]});
  await openSearch('division');
  await press(contents, '1', {in: searchField, modifiers: ['control'], until: activeSession, untilArgs: [sidebarFirst, true]});
  await expectPage(contents, 'Ctrl+1 leaves both results and the query untouched', ({button, nav}, first, recent) =>
    nav?.querySelector('input[type="search"]')?.value === 'division' && !!button(first, nav) && !!button(recent, nav),
  sidebarFirst, sidebarRecent);
  await captureSidebar('sidebar-filtered');

  await openSearch('division');
  await type(contents, 'session search', searchField, 'no matching sidebar fixture', {
    until: ({nav}) => nav?.innerText.includes('No matching sessions'),
  });
  await press(contents, '1', {
    in: searchField, modifiers: ['control'], until: searchFocused, untilArgs: ['no matching sidebar fixture'],
  });
  await expectPage(contents, 'an empty search does not change the conversation', ({headingIs}, title) => headingIs(title), sidebarFirst);
  await openSearch('no matching sidebar fixture');
  await filterSessions();
  await clickButton(contents, sidebarRecent, 'nav', {until: activeSession, untilArgs: [sidebarRecent]});

  const actions = await expectPage(contents, 'the Recent row with its action controls', ({button, nav, point}, title) => {
    const toggle = button(`Session actions: ${title}`, nav);
    if (point(toggle)) return toggle.getAttribute('aria-expanded') === 'true' ? 'expanded' : 'collapsed';
    return point(button(title, nav)) && 'hover';
  }, sidebarRecent);
  const deleteLabel = `Delete session: ${sidebarRecent}`;
  const deleteReady = {until: ({button, nav, ready}, label) => ready(button(label, nav)), untilArgs: [deleteLabel]};
  if (actions === 'hover') await hover(contents, 'the Recent row', ({button, nav}, title) => button(title, nav),
    {args: [sidebarRecent], ...deleteReady});
  else if (actions === 'collapsed') await clickButton(contents, `Session actions: ${sidebarRecent}`, 'nav', deleteReady);
  const deletionOpen = {
    until: ({headingIs, visible}, title) => headingIs(title) && visible(document.querySelector('dialog[open][aria-label="Delete session"]')),
    untilArgs: [sidebarRecent],
  };
  await clickButton(contents, deleteLabel, 'nav', deletionOpen);
  for (const key of ['1', 'Tab', 'F']) {
    await press(contents, key, {
      in: () => document.activeElement, modifiers: key === 'F' ? ['control', 'shift'] : ['control'], ...deletionOpen,
    });
  }
  await clickButton(contents, 'Cancel');
  await expectPage(contents, 'the modal closes without changing the active session or the query',
    ({button, headingIs, nav}, title) => !document.querySelector('dialog[open][aria-label="Delete session"]') &&
      headingIs(title) && button(title, nav)?.getAttribute('aria-current') === 'true' &&
      nav?.querySelector('input[type="search"]')?.value === 'division', sidebarRecent);

  window.setContentSize(760, 800);
  await expectPage(contents, 'the compact Sessions button', ({button, main, visible}) =>
    innerWidth === 760 && visible(button('Sessions', main)));
  await openSearch('division', true);
  await press(contents, '1', {
    in: searchField, modifiers: ['control'], untilArgs: [sidebarFirst],
    until: ({composer, dialog, headingIs}, title) => !dialog && headingIs(title) && document.activeElement === composer,
  });
  await openSearch('division', true);
  await clickButton(contents, 'Close sessions', 'dialog');
  await expectPage(contents, 'the compact Sessions dialog to close', ({dialog}) => !dialog);
  window.setContentSize(1440, 900);
  await expectPage(contents, 'the restored desktop sidebar', ({button, dialog, nav, tabFor, visible}, title) =>
    innerWidth === 1440 && innerHeight === 900 && !dialog && visible(tabFor('sidebar')) && !!button(title, nav), sidebarFirst);
  await expectPage(contents, `the ${sidebarFirst} chat selected`, activeSession, sidebarFirst);

  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Files', 'menu');
  await expectPage(contents, 'the Files tile for the selected local project', ({menu, tabFor, visible}) =>
    !menu && tabFor('files')?.getAttribute('aria-selected') === 'true' &&
      visible(document.querySelector('[aria-label="Project files"]')));
  await checkDisclosure(sidebarFilename, undefined, 'file');
  await press(contents, 'Enter', {
    in: ({button}, title) => button(title), args: [sidebarFilename], untilArgs: [sidebarFileText],
    until: ({visible}, text) => {
      const preview = document.querySelector('[aria-label="File preview"] pre');
      return visible(preview) && preview.textContent === text;
    },
  });

  await clickTab(contents, 'files');
  await expectPage(contents, 'keyboard focus on the Files tab before opening the palette', ({tabFor}) =>
    document.activeElement === tabFor('files'));
  await press(contents, 'K', {
    in: ({tabFor}) => tabFor('files'), modifiers: ['control'],
    until: ({commandPalette}) => !!commandPalette?.contains(document.activeElement),
  });
  await press(contents, 'K', {
    in: ({commandPalette}) => commandPalette?.querySelector(':focus'), modifiers: ['control'],
    until: ({commandPalette}) => !commandPalette,
  });
}

export async function verify({fixture, journal, open, env, root}) {
  await fixture();
  await journal();
  const native = addon();
  const data = appData(env);
  const rows = JSON.parse(await native.listSessions(data));
  const first = rows.find(row => row.title === orchard.prompt);
  const recent = rows.find(row => row.title === station.prompt);
  assert.ok(first && recent, 'The two sidebar fixture sessions must survive native shutdown');
  try {
    await native.createProject(data, 'Orchard', join(root, 'orchard'), '');
    await native.moveSession(data, first.id, 'Orchard');
    await native.renameSession(data, first.id, sidebarFirst);
    await native.renameSession(data, recent.id, sidebarRecent);
    await writeFile(join(root, 'orchard', sidebarFilename), sidebarFileText);
  } finally {
    await native.shutdown(data);
  }
  await writeFile(protocolLog(root), '');
  await open();
  assert.deepEqual(await protocolFrames(root), [], 'Sidebar navigation and file previews must not contact the harness');
}

export async function run({window}) {
  return exerciseSidebar(window);
}
