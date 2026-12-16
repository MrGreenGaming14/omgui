import assert from 'node:assert/strict';
import {mkdir, readFile, rename, rmdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {once} from 'node:events';

const project = 'orchard';
const original = 'Private baseline';
const external = 'New notes written outside the app';
const newer = 'Another outside edit while the close dialog is open';
const hiddenDraft = 'Uncommitted hidden draft';
const saved = 'Saved while Notes is detached';

export async function exerciseNotesClose(window, {app, BrowserWindow, clipboard, dialog}, phase, data, folder,
  {click, clickButton, evaluate, expectPage, focusWindow, press, screenshot, type, waitFor}, expectExit) {
  const contents = window.webContents;
  await once(contents, 'did-finish-load');
  window.setContentSize(1280, 800);
  await focusWindow(window);
  dialog.showOpenDialog = async (_window, options) => {
    assert.deepEqual(options.properties, ['openDirectory']);
    return {canceled: false, filePaths: [folder]};
  };

  const notePath = join(data, 'projects', `${project}.ideas.md`);
  const settingsPath = join(data, 'projects', `${project}.json`);
  const isSharedOnDisk = async () => JSON.parse(await readFile(settingsPath, 'utf8')).ideas_in_context === true;
  const noteMatches = ({notes, visible}, text, shared) => {
    const editor = notes?.querySelector('textarea');
    const sharing = notes?.querySelector('input[type="checkbox"]');
    return visible(editor) && editor.value === text && sharing?.checked === shared;
  };
  const noteState = (text, shared) => ({until: noteMatches, untilArgs: [text, shared]});
  const waitNote = (target, text, shared) => expectPage(target, 'the expected note and sharing setting', noteMatches, text, shared);
  const writableNote = ({notes}) => notes?.querySelector('textarea:not([readonly])');
  const selectNote = async (target, draft = null) => {
    await click(target, 'a writable note', writableNote, {
      until: ({notes}) => document.activeElement === notes?.querySelector('textarea'),
    });
    await press(target, 'A', {in: writableNote, modifiers: ['control'], until: ({notes}, draft) => {
      const editor = notes?.querySelector('textarea');
      return editor && document.activeElement === editor && (draft === null || editor.value === draft) &&
        editor.selectionStart === 0 && editor.selectionEnd === editor.value.length;
    }, untilArgs: [draft]});
  };
  const edit = async (target, text, shared) => {
    await selectNote(target);
    await type(target, 'the notes editor', writableNote, text, noteState(text, shared));
  };
  const toggleSharing = (target, text, shared) => click(target, 'the Notes sharing setting',
    ({notes}) => notes?.querySelector('input[type="checkbox"]'), noteState(text, shared));
  const openNotes = async () => {
    if (await evaluate(contents, ({tabFor, visible}) => visible(tabFor('notes')))) return;
    await clickButton(contents, 'Arrange layout', {pane: 'chat'});
    await clickButton(contents, 'Split horizontally', 'menu');
    await clickButton(contents, 'Notes', 'menu');
  };
  const hideNotes = async () => {
    await clickButton(contents, 'Close Notes', {pane: 'notes'}, {until: ({notes, tabFor, visible}) =>
      !tabFor('notes') && !visible(notes) && visible(tabFor('chat'))});
  };
  const expectPrompt = () => expectPage(contents, `the close prompt naming ${project}`, ({notesCloseDialog, visible}, project) =>
    visible(notesCloseDialog) && notesCloseDialog.innerText.includes(project), project);
  const screenshotPrompt = async name => {
    if (!process.env.OMGUI_SCREENSHOT) return;
    await expectPage(contents, 'the settled, visible close prompt', ({notesCloseDialog, visible}) =>
      visible(notesCloseDialog) && getComputedStyle(notesCloseDialog).opacity === '1' &&
      notesCloseDialog.getAnimations({subtree: true}).every(animation =>
        !Number.isFinite(animation.effect?.getComputedTiming().endTime) ||
        (!animation.pending && animation.playState !== 'running')));
    await evaluate(contents, () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    await screenshot(contents, name);
  };
  const keepEditing = async () => {
    await clickButton(contents, 'Keep editing', 'notesCloseDialog', {until: ({notesCloseDialog, visible}) => !visible(notesCloseDialog)});
  };
  const detach = async () => {
    await clickButton(contents, 'Open in a window', {pane: 'notes'});
    const child = await waitFor(() => BrowserWindow.getAllWindows().find(other => other !== window),
      () => 'Notes did not open in its own window');
    await waitNote(child.webContents, saved, false);
    return child;
  };

  await openNotes();
  await clickButton(contents, 'Choose project folder…', 'notes', noteState(phase === 'save' ? '' : saved, false));

  if (phase === 'check') {
    assert.equal(await readFile(notePath, 'utf8'), saved);
    assert.equal(await isSharedOnDisk(), false);
    expectExit();
    window.close();
    return;
  }

  if (phase === 'discard') {
    await toggleSharing(contents, saved, true);
    window.close();
    await expectPrompt();
    assert.equal(await isSharedOnDisk(), false);
    await expectPage(contents, 'the close prompt ready for Escape', ({notesCloseDialog, button, ready}) =>
      notesCloseDialog?.matches(':modal') && ready(button('Keep editing', notesCloseDialog)) &&
      document.hasFocus() && notesCloseDialog.contains(document.activeElement));
    await press(contents, 'Escape', {in: ({notesCloseDialog}) => notesCloseDialog?.contains(document.activeElement) && document.activeElement,
      until: ({notesCloseDialog, visible}) => !visible(notesCloseDialog)});
    await waitNote(contents, saved, true);
    await edit(contents, 'Discard this text', true);
    await hideNotes();
    window.close();
    await expectPrompt();
    await screenshotPrompt('notes-hidden-close');
    expectExit();
    await clickButton(contents, 'Discard', 'notesCloseDialog', {closesWindow: true});
    return;
  }

  await edit(contents, original, false);
  const savedNote = ({notes}) => notes?.innerText.includes('All changes saved');
  await clickButton(contents, 'Save', 'notes', {until: savedNote});
  assert.equal(await readFile(notePath, 'utf8'), original);
  await writeFile(notePath, external);
  const draft = 'Copy this draft before reloading';
  await edit(contents, draft, false);
  await clickButton(contents, 'Save', 'notes', {until: ({notes, button, ready}) => {
    const warning = notes?.querySelector('[role="alert"]')?.innerText ?? '';
    return warning.includes('changed on disk') && /replac/i.test(warning) && /unsaved/i.test(warning) &&
      !warning.includes('omgui:') && ready(button('Reload saved notes', notes));
  }});
  assert.equal(await readFile(notePath, 'utf8'), external, 'stale Save must not overwrite the external edit');
  await clipboard.writeText('Isolated Notes clipboard before copy');
  await selectNote(contents, draft);
  await press(contents, 'C', {in: writableNote, modifiers: ['control']});
  await waitFor(async () => (await clipboard.readText()) === draft, () => 'Could not copy the stale draft');
  await screenshot(contents, 'notes-stale');

  await writeFile(notePath, original);
  await clickButton(contents, 'Save', 'notes', {until: ({notes}) =>
    notes?.innerText.includes('All changes saved') && !notes.querySelector('[role="alert"]')});
  assert.equal(await readFile(notePath, 'utf8'), draft);
  await edit(contents, original, false);
  await clickButton(contents, 'Save', 'notes', {until: savedNote});
  assert.equal(await readFile(notePath, 'utf8'), original);

  await writeFile(notePath, external);
  await edit(contents, draft, false);
  await clickButton(contents, 'Save', 'notes', {until: ({notes}) =>
    notes?.querySelector('[role="alert"]')?.innerText.includes('changed on disk')});
  await clickButton(contents, 'Reload saved notes', 'notes', noteState(external, false));

  await edit(contents, hiddenDraft, false);
  await toggleSharing(contents, hiddenDraft, true);
  await hideNotes();
  window.close();
  window.close();
  await expectPrompt();
  await writeFile(notePath, newer);
  await clickButton(contents, 'Save', 'notesCloseDialog', {until: ({notesCloseDialog}) =>
    notesCloseDialog?.innerText.includes('changed on disk')});
  assert.equal(await readFile(notePath, 'utf8'), newer);
  assert.equal(await isSharedOnDisk(), false, 'a failed close-save must not enable note sharing');
  await keepEditing();
  await openNotes();
  await waitNote(contents, hiddenDraft, true);
  await clickButton(contents, 'Reload saved notes', 'notes', noteState(newer, false));

  await edit(contents, saved, false);
  const backup = `${notePath}.held`;
  await rename(notePath, backup);
  await mkdir(notePath);
  window.close();
  await expectPrompt();
  await clickButton(contents, 'Save', 'notesCloseDialog', {until: ({notesCloseDialog}) =>
    !!notesCloseDialog?.querySelector('[role="alert"]')});
  await keepEditing();
  await waitNote(contents, saved, false);
  await rmdir(notePath);
  await rename(backup, notePath);

  const child = await detach();
  child.close();
  await waitFor(() => child.isDestroyed(), () => 'Closing the detached Notes window did not reattach it');
  await focusWindow(window);
  await waitNote(contents, saved, false);
  const detached = await detach();
  window.close();
  assert.ok(!window.isVisible() && detached.isVisible(), 'Closing the workspace must keep detached Notes open');
  app.quit();
  await expectPrompt();
  await keepEditing();
  assert.ok(!detached.isDestroyed(), 'canceling the pending close and quit must leave Notes detached');
  await waitNote(detached.webContents, saved, false);
  app.quit();
  await expectPrompt();
  await screenshotPrompt('notes-detached-quit');
  expectExit();
  await clickButton(contents, 'Save', 'notesCloseDialog', {closesWindow: true});
}
