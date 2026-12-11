import assert from 'node:assert/strict';
import {once} from 'node:events';
import {readFile, readdir, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {join} from 'node:path';
import {approvalTurn, interruptTurn, orchard, seedInterruptTurn, station} from './smoke-codex.mjs';

const counterTitle = 'Orchard tally';
const transcriptTitle = 'Selected session notes';
const checklistTitle = 'Orchard checklist';
const newItemSelector = 'input[placeholder="Add an item"]';
const completedChecklist = [['Pick apples', 'normal'], ['Water the trees', 'muted']];
const emptyNotes = 'Session notes are unavailable.';
const notGranted = 'Session access not granted.';
const granted = 'Session access granted.';
const privateText = [orchard, station, interruptTurn, seedInterruptTurn].flatMap(({prompt, reply}) => [prompt, reply]);
privateText.push(approvalTurn.prompt, approvalTurn.partial, approvalTurn.remainder.trim(), approvalTurn.command);

// The application still authenticates the IPC sender, owns the dialog and
// persists the permission. Substitute only the native dialog's user response.
export function interceptSessionConsent(dialog) {
  const prompts = [];
  let armed = false;
  dialog.showMessageBox = (parent, options) => new Promise(resolve => {
    const respond = response => resolve({response, checkboxChecked: false});
    prompts.push({parent, options, respond});
    if (!armed) respond(0);
    armed = false;
  });
  return {
    prompts,
    arm() {
      assert.ok(!armed, 'A native permission response is already armed');
      armed = true;
      return prompts.length;
    },
  };
}

function replaceStarter(source, original, replacement) {
  assert.ok(source.includes(original), `Expected editable starter code containing ${JSON.stringify(original)}`);
  return source.replace(original, replacement);
}

function expectCount(contents, expectPage, tile, count, caption = 'Tally score') {
  return expectPage(contents, `${tile} rendering ${caption}: ${count}`, ({button, ready, userTileFor, visible}, key, label) => {
    const mount = userTileFor(key);
    return visible(mount) && ready(button('Increment', mount)) &&
      [...mount.querySelectorAll('*')].some(node => visible(node) && node.textContent.trim() === label);
  }, tile, `${caption}: ${count}`);
}

function expectChecklist(contents, expectPage, checklist, rows = [], draft = '', rejected = false) {
  const description = checklist ? `the original checklist pane with draft ${JSON.stringify(draft)} and rows ${JSON.stringify(rows)}`
    : 'a read-only checklist preview';
  const warning = 'Input is too long. Use less text.';
  return expectPage(contents, `${description}${rejected ? ' and a visible length warning' : ''}`,
    ({author, button, name, paneFor, ready, userTileFor, visible}, checklist, selector, rows, draft, warning, rejected) => {
      const mount = checklist ? userTileFor(checklist.instance) : author?.querySelector('[aria-label="Live preview"]');
      if (!visible(mount)) return false;
      if (checklist) {
        const pane = paneFor(checklist.instance);
        if (pane?.dataset.pane !== checklist.pane || pane.dataset.activeTile !== checklist.instance) return false;
      }
      const input = mount.querySelector(selector);
      const checkbox = mount.querySelector('input[type="checkbox"]');
      const add = button('Add', mount);
      const labeled = (control, label) => visible(control) &&
        (control.getAttribute('aria-label') ?? Array.from(control.labels, node => node.textContent.trim()).join(' ')) === label;
      if (!labeled(input, 'New item') || !labeled(checkbox, 'All done') || !add || input.value !== draft ||
          !ready(input) || input.readOnly !== !checklist || ready(checkbox) !== !!checklist ||
          ready(add) !== (!!checklist && draft !== '')) return false;
      const message = (input.getAttribute('aria-describedby') ?? '').split(/\s+/)
        .map(id => document.getElementById(id)).find(node => node?.textContent.trim() === warning);
      if (rejected ? !visible(message) || getComputedStyle(message).opacity !== '1' : message) return false;
      const items = [...mount.querySelectorAll('button')].filter(item => item !== add && visible(item));
      return items.length === rows.length && items.every((item, index) => {
        const [label, tone] = rows[index];
        return ready(item) && name(item) === label && item.querySelector('[data-tone]')?.dataset.tone === tone;
      });
    }, checklist, newItemSelector, rows, draft, warning, rejected);
}

function assertPrivateTextAbsent(text, hide = privateText) {
  // Inspect only the user tile: the built-in Chat may still display this text.
  // Use textContent so hidden DOM does not count as a successful redaction.
  for (const value of hide) assert.ok(!text.includes(value), `User tile exposed private text ${JSON.stringify(value)}`);
}

async function expectNotes(contents, expectPage, tile, {show = [], hide = privateText, empty = false, allow = true} = {}) {
  const required = [...show, ...(empty ? [emptyNotes] : []), ...(allow ? [] : [notGranted])];
  const text = await expectPage(contents, `session note tile containing ${JSON.stringify(required)}`,
    ({userTileFor, visible}, key, required) => {
      const mount = userTileFor(key);
      if (!visible(mount)) return null;
      const text = mount.textContent;
      return required.every(value => text.includes(value)) ? text : null;
    }, tile, required);
  assertPrivateTextAbsent(text, hide);
  if (allow) assert.ok(!text.includes(notGranted), 'A granted tile still displays a permission refusal');
}

async function expectSavedCounters(appData, waitFor, counters) {
  function active(tree, id) {
    return tree?.type === 'pane' ? tree.active === id :
      tree?.type === 'split' && (active(tree.first, id) || active(tree.second, id));
  }
  await waitFor(async () => {
    const layout = JSON.parse(await readFile(join(appData(), 'electron-layout.json'), 'utf8'));
    return counters.every(id => active(layout.root, id));
  }, () => 'The layout did not persist both active user counter instances before reload');
}

const instancePattern = /^user:([\w-]+):[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i;

export async function exerciseUserTiles(window, BrowserWindow, consent, ui) {
  const {appData, clickButton, clickTab, evaluate, expectPage, mouseClick, pressKey, screenshot, selectSession, typeMessage, waitFor} = ui;
  const contents = window.webContents;
  const authorClick = label => clickButton(contents, label, 'author');
  async function openAuthor(label) {
    await clickButton(contents, 'Add tile', {pane: 'chat'});
    await clickButton(contents, label, 'menu');
  }
  async function closeAuthor() {
    await authorClick('Close');
    await expectPage(contents, 'the user tile editor to close', ({author, visible}) => !visible(author));
  }
  async function editField(label, transform) {
    mouseClick(contents, await expectPage(contents, `a clickable ${label} field`,
      ({field, point}, label) => point(field(label)), label));
    await expectPage(contents, `focus in ${label}`,
      ({field}, label) => document.activeElement === field(label), label);
    const before = await evaluate(contents, ({field}, label) => field(label).value, label);
    const value = transform(before);
    assert.notEqual(value, before, `Smoke must edit ${label}, not simply accept a prefilled starter`);
    contents.selectAll();
    await expectPage(contents, `all ${label} text selected`, ({field}, label) => {
      const input = field(label);
      return input.selectionStart === 0 && input.selectionEnd === input.value.length;
    }, label);
    await contents.insertText(value);
    await expectPage(contents, `the edited ${label}`, ({field}, label, value) => field(label)?.value === value, label, value);
  }
  function expectPreview(text) {
    return expectPage(contents, `an unsaved preview containing ${JSON.stringify(text)}`, ({author, visible}, text) => {
      const preview = author?.querySelector('[aria-label="Live preview"]');
      return visible(preview) && preview.innerText.includes(text);
    }, text);
  }

  async function startTile(starter, title) {
    await openAuthor('Create tile');
    await authorClick(starter);
    await editField('Title', () => title);
  }
  async function saveTile(title) {
    await authorClick('Save tile');
    await expectPage(contents, `${title} saved by the editor`,
      ({author, visible}) => visible(author) && author.innerText.includes('Tile saved.'));
  }
  async function createTile(starter, title, customize) {
    await startTile(starter, title);
    if (starter === 'Counter') {
      const original = await evaluate(contents, ({field}) => field('Rhai source').value);
      await editField('Rhai source', () => 'fn view(state, ctx) {');
      await expectPreview('Could not preview tile:');
      await editField('Rhai source', () => customize(original));
      await expectPreview('Tally score: 0');
    } else {
      await editField('Rhai source', customize);
    }
    await saveTile(title);
    await closeAuthor();
  }
  function selectedUserTile(pane, title) {
    return expectPage(contents, `${title} opened as a distinct user tile in the ${pane} pane`,
      ({name, paneFor, visible}, pane, title) => {
        const tab = paneFor(pane)?.querySelector('[role="tab"][data-tile^="user:"][aria-selected="true"]');
        return visible(tab) && name(tab) === title ? tab.dataset.tile : null;
      }, pane, title);
  }
  async function addUserTile(pane, title) {
    await clickButton(contents, 'Add tile', {pane});
    await clickButton(contents, title, 'menu');
    return selectedUserTile(pane, title);
  }

  await openAuthor('Manage tiles');
  await expectPage(contents, 'an empty user tile catalog in the isolated profile',
    ({author, visible}) => visible(author) && author.innerText.includes('No user tiles yet.'));
  await closeAuthor();
  await createTile('Counter', counterTitle, source => replaceStarter(
    replaceStarter(source, 'state.count += 1;', 'state.count += 3;'), 'Count: ${state.count}', 'Tally score: ${state.count}'));
  const first = await addUserTile('chat', counterTitle);
  const second = await addUserTile('composer', counterTitle);
  const counterDefinition = instancePattern.exec(first)?.[1];
  assert.ok(counterDefinition, 'The first counter needs a namespaced definition and a generated instance ID');
  assert.equal(instancePattern.exec(second)?.[1], counterDefinition);
  assert.notEqual(first, second, 'Opening a definition twice must create distinct instances');
  await expectCount(contents, expectPage, first, 0);
  await expectCount(contents, expectPage, second, 0);
  await clickButton(contents, 'Increment', {userTile: first});
  await expectCount(contents, expectPage, first, 3);
  await clickButton(contents, 'Increment', {userTile: first});
  await expectCount(contents, expectPage, first, 6);
  await expectCount(contents, expectPage, second, 0);

  await clickButton(contents, 'Open in a window', {pane: second});
  const detached = await waitFor(() => BrowserWindow.getAllWindows().find(candidate => candidate !== window),
    () => 'The second user tile did not detach into a native window');
  await expectCount(detached.webContents, expectPage, second, 0);
  assert.equal(await detached.webContents.executeJavaScript('typeof window.omgui'), 'undefined',
    'A detached user tile must not get the trusted bridge');
  await expectPage(contents, 'no second tile content duplicated in the workspace', ({userTileFor, visible}, key) =>
    !visible(userTileFor(key)), second);
  detached.focus();
  detached.webContents.focus();
  await clickButton(detached.webContents, 'Increment', {userTile: second});
  await expectCount(detached.webContents, expectPage, second, 3);

  window.focus();
  contents.focus();
  await openAuthor('Manage tiles');
  await authorClick(`Edit ${counterTitle}`);
  const previousSource = await evaluate(contents, ({field}) => field('Rhai source').value);
  await editField('Rhai source', source => replaceStarter(source, 'Tally score:', 'Saved tally:'));
  await expectPreview('Saved tally: 0');
  await screenshot(contents, 'author-preview');
  await authorClick('Save tile');
  await expectPage(contents, 'the edited tile to be saved',
    ({author, visible}) => visible(author) && author.innerText.includes('Tile saved.'));
  await closeAuthor();
  await expectCount(contents, expectPage, first, 6, 'Saved tally');
  await expectCount(detached.webContents, expectPage, second, 3, 'Saved tally');

  const profileDir = join(appData(), 'profiles', 'default');
  const profile = join(profileDir, 'profile.toml');
  const manifest = await readFile(profile, 'utf8');
  const scripts = join(profileDir, 'scripts', 'user-tiles');
  const files = (await readdir(scripts)).filter(name => name.startsWith(`${counterDefinition}-`));
  assert.equal(files.length, 1, 'Editing an unshared script should retain its backing file');
  const script = join(scripts, files[0]);
  const externalTitle = 'Live orchard tally';
  await writeFile(profile, replaceStarter(manifest, `title = "${counterTitle}"`, `title = "${externalTitle}"`));
  await writeFile(script, replaceStarter(previousSource, 'Tally score:', 'External tally:'));
  assert.equal(await selectedUserTile('chat', externalTitle), first);
  await expectPage(detached.webContents, 'the detached title to follow the external edit',
    (_page, title) => document.title === `${title} — Oh My GUI`, externalTitle);
  await expectCount(contents, expectPage, first, 6, 'External tally');
  await expectCount(detached.webContents, expectPage, second, 3, 'External tally');
  await screenshot(detached.webContents, 'edited-detached');

  await writeFile(script, 'fn view(state, ctx) {');
  for (const [target, key] of [[contents, first], [detached.webContents, second]]) {
    await expectPage(target, 'the malformed edit to report a tile error', ({userTileFor, visible}, tile) => {
      const mount = userTileFor(tile);
      return visible(mount) && /Could not run tile.*Compile user tile/i.test(mount.textContent);
    }, key);
  }
  await writeFile(script, previousSource);
  await writeFile(profile, manifest);
  await expectCount(contents, expectPage, first, 6);
  await expectCount(detached.webContents, expectPage, second, 3);
  detached.focus();
  detached.webContents.focus();
  await clickButton(detached.webContents, 'Return to workspace');
  await waitFor(() => detached.isDestroyed(), () => 'Returning the second counter did not close its native window');
  window.focus();
  contents.focus();
  await expectCount(contents, expectPage, first, 6);
  await expectCount(contents, expectPage, second, 3);

  await expectSavedCounters(appData, waitFor, [first, second]);
  const url = contents.getURL();
  const loaded = once(contents, 'did-finish-load');
  contents.reload();
  await loaded;
  assert.equal(contents.getURL(), url);
  await expectCount(contents, expectPage, first, 6);
  await expectCount(contents, expectPage, second, 3);
  await clickTab(contents, 'chat');
  await clickTab(contents, 'composer');
  await selectSession(contents, orchard, station);

  await createTile('Read-only transcript', transcriptTitle, source => {
    // Render any delivered snapshot, so the script itself cannot mask a host
    // leak by discarding data that did not match the current session context.
    source = replaceStarter(source, 'ctx.session == () || snapshot == () || snapshot.session != ctx.session', 'snapshot == ()');
    source = replaceStarter(source, 'ui.text(message.role,', 'ui.text("Note from " + message.role,');
    return replaceStarter(source, 'No session transcript available.', emptyNotes);
  });
  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await clickButton(contents, 'Split horizontally', 'menu');
  await clickButton(contents, transcriptTitle, 'menu');
  const transcript = await expectPage(contents, 'the edited transcript definition visible beside Chat',
    ({name, paneFor, visible}, title) => {
      const tab = [...document.querySelectorAll('[role="tab"][data-tile^="user:"][aria-selected="true"]')]
        .find(tab => visible(tab) && name(tab) === title && tab.closest('[data-pane]') !== paneFor('chat'));
      return tab?.dataset.tile;
    }, transcriptTitle);
  const transcriptDefinition = instancePattern.exec(transcript)?.[1];
  assert.ok(transcriptDefinition && transcriptDefinition !== counterDefinition, 'The transcript needs its own definition ID');
  await expectNotes(contents, expectPage, transcript, {empty: true, allow: false});
  assert.equal(consent.prompts.length, 0, 'Creating, editing, and opening a tile must neither prompt nor grant access');

  async function changeAccess(allow) {
    await openAuthor('Manage tiles');
    await authorClick(`Edit ${transcriptTitle}`);
    if (allow === null) {
      await authorClick('Revoke session access');
    } else {
      const index = consent.arm();
      await authorClick('Grant session access');
      const {parent, options, respond} = await waitFor(() => consent.prompts[index],
        () => 'Grant session access did not request confirmation from the native host');
      assert.equal(parent?.id, window.id, 'Permission confirmation must belong to the trusted workspace window');
      assert.equal(options.title, 'Allow session transcript access?');
      assert.ok(options.message.includes(transcriptTitle) && options.message.includes(transcriptDefinition),
        'The permission prompt must identify the author-edited tile');
      assert.match(options.message, /selected session/i);
      assert.match(options.detail, /read-only/i);
      assert.deepEqual(options.buttons, ['Cancel', 'Allow']);
      assert.equal(options.cancelId, 0);
      assert.equal(options.defaultId, 0);
      const pendingText = await evaluate(contents,
        ({userTileFor}, key) => userTileFor(key)?.textContent ?? '', transcript);
      assertPrivateTextAbsent(pendingText);
      respond(allow ? 1 : 0);
    }
    await expectPage(contents, allow ? granted : notGranted, ({author, button, ready, visible}, status, action) =>
      visible(author) && author.innerText.includes(status) && ready(button(action, author)),
    allow ? granted : notGranted, allow ? 'Revoke session access' : 'Grant session access');
    await closeAuthor();
  }

  await changeAccess(false);
  await expectNotes(contents, expectPage, transcript, {empty: true, allow: false});
  assert.equal(consent.prompts.length, 1, 'Refusing access must leave the tile ungranted');
  await changeAccess(true);
  await expectNotes(contents, expectPage, transcript, {
    show: [orchard.prompt, orchard.reply, 'Note from assistant'],
    hide: [station.prompt, station.reply, seedInterruptTurn.prompt, seedInterruptTurn.reply],
  });

  mouseClick(contents, await expectPage(contents, 'the clickable Message composer', ({composer, point}) => point(composer)));
  await typeMessage(contents, seedInterruptTurn.prompt);
  await clickButton(contents, 'Send', {pane: 'composer'});
  // Wait for the scripted tile before touching the UI again. Session switching
  // or a workspace reload must not be necessary for it to receive live data.
  await expectNotes(contents, expectPage, transcript, {
    show: [orchard.reply, seedInterruptTurn.prompt, seedInterruptTurn.reply], hide: [station.prompt, station.reply],
  });
  await clickButton(contents, 'Interrupt', {pane: 'composer'});
  await expectPage(contents, 'the live turn stopped', ({button, composer, hasMessage, paneFor, ready}, reply) =>
    hasMessage(reply) && ready(composer) && !button('Interrupt', paneFor('composer') ?? null), seedInterruptTurn.reply);

  await selectSession(contents, station, orchard);
  await expectNotes(contents, expectPage, transcript, {show: [station.prompt, station.reply], hide: [orchard.prompt, orchard.reply]});
  await clickButton(contents, 'New session', 'nav');
  await expectPage(contents, 'a workspace with no selected session', ({headingIs}) => headingIs('New session'));
  await expectNotes(contents, expectPage, transcript, {empty: true});
  await selectSession(contents, orchard, station);
  await expectNotes(contents, expectPage, transcript, {show: [orchard.reply], hide: [station.prompt, station.reply]});

  await changeAccess(null);
  await expectNotes(contents, expectPage, transcript, {empty: true, allow: false});
  assert.equal(consent.prompts.length, 2, 'Revocation must not require native confirmation');

  const fixture = await readFile(new URL('../crates/omgui-tile-api/tests/fixtures/v1/checklist/tile.rhai', import.meta.url));
  const promptsBeforeChecklist = consent.prompts.length;
  await startTile('Counter', checklistTitle);
  await editField('Rhai source', () => fixture.toString('utf8'));
  await expectChecklist(contents, expectPage, null);
  assert.equal(await evaluate(contents, ({field}) => field('Request read-only session access')?.checked), false,
    'The local checklist should not request session access');
  await saveTile(checklistTitle);
  assert.ok(await evaluate(contents, ({author, button}) =>
    !button('Grant session access', author) && !button('Revoke session access', author)),
    'The saved local checklist should have no session permission controls');
  await closeAuthor();

  const pane = await expectPage(contents, 'the composer pane ID', ({paneFor}) => paneFor('composer')?.dataset.pane);
  const instance = await addUserTile('composer', checklistTitle);
  const checklist = {instance, pane};
  const checklistDefinition = instancePattern.exec(instance)?.[1];
  assert.ok(checklistDefinition && checklistDefinition !== counterDefinition && checklistDefinition !== transcriptDefinition,
    'The checklist needs its own definition and instance ID');
  const checklistScripts = (await readdir(scripts)).filter(name => name.startsWith(`${checklistDefinition}-`));
  assert.equal(checklistScripts.length, 1, 'The checklist should have its own saved script');
  assert.deepEqual(await readFile(join(scripts, checklistScripts[0])), fixture, 'The author must save the fixture byte-for-byte');
  await expectChecklist(contents, expectPage, checklist);

  async function focusNewItem() {
    mouseClick(contents, await expectPage(contents, 'a clickable New item input', ({point, userTileFor}, key, selector) =>
      point(userTileFor(key)?.querySelector(selector)), instance, newItemSelector));
    await expectPage(contents, 'focus in New item', ({userTileFor}, key, selector) =>
      document.activeElement === userTileFor(key)?.querySelector(selector), instance, newItemSelector);
  }
  const [[keyboardItem], [pointerItem]] = completedChecklist;
  const afterEnter = [[keyboardItem, 'normal']];
  await focusNewItem();
  // Enter must use the last edit without waiting for another host view.
  await contents.insertText(keyboardItem.slice(0, -1));
  await contents.insertText(keyboardItem.slice(-1));
  pressKey(contents, 'Enter');
  await expectChecklist(contents, expectPage, checklist, afterEnter);

  await focusNewItem();
  const prefix = pointerItem.slice(0, -1);
  await contents.insertText(prefix);
  await expectChecklist(contents, expectPage, checklist, afterEnter, prefix);
  const {clipboard} = createRequire(import.meta.url)('electron');
  // The UTF-8 bytes and escaped quotes together exceed the serialized event budget.
  clipboard.writeText('💬'.repeat(4_075) + '"'.repeat(24));
  try {
    contents.paste();
    await expectChecklist(contents, expectPage, checklist, afterEnter, prefix, true);
    await screenshot(contents, 'checklist-limit');
  } finally {
    clipboard.clear();
  }
  await contents.insertText(pointerItem.slice(-1));
  await expectChecklist(contents, expectPage, checklist, afterEnter, pointerItem);
  await clickButton(contents, 'Add', {userTile: instance});
  await expectChecklist(contents, expectPage, checklist, [...afterEnter, [pointerItem, 'normal']]);
  await clickButton(contents, pointerItem, {userTile: instance});
  // The unchanged fixture toggles only when select sends the correct item ID.
  await expectChecklist(contents, expectPage, checklist, completedChecklist);

  await clickTab(contents, 'composer');
  await expectPage(contents, 'the composer active in the original checklist pane',
    ({paneFor, userTileFor, visible}, {instance, pane}) => {
      const composerPane = paneFor('composer');
      return composerPane?.dataset.pane === pane && composerPane.dataset.activeTile === 'composer' && !visible(userTileFor(instance));
    }, checklist);
  await clickTab(contents, instance);
  await expectChecklist(contents, expectPage, checklist, completedChecklist);
  assert.equal(consent.prompts.length, promptsBeforeChecklist, 'Authoring and using a local checklist must not prompt for access');
  await screenshot(contents, 'checklist');
  return {first, second, transcript, checklist};
}

export async function exerciseUserTileRestart(window, consent, ui, {first, second, transcript, checklist}) {
  const {clickTab, expectPage, selectSession} = ui;
  const contents = window.webContents;
  await selectSession(contents, orchard, station);
  await expectNotes(contents, expectPage, transcript, {empty: true, allow: false});
  await expectChecklist(contents, expectPage, checklist, completedChecklist);
  await clickTab(contents, first);
  await clickTab(contents, second);
  await expectCount(contents, expectPage, first, 6);
  await expectCount(contents, expectPage, second, 3);
  assert.equal(consent.prompts.length, 0, 'Restoring saved instances must not prompt or restore a revoked grant');
}
