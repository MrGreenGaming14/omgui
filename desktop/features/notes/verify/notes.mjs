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
  {clickButton, evaluate, expectPage, mouseClick, pressKey, screenshot, waitFor}, expectExit) {
  const contents = window.webContents;
  await once(contents, 'did-finish-load');
  window.setContentSize(1280, 800);
  window.focus();
  contents.focus();
  dialog.showOpenDialog = async (_window, options) => {
    assert.deepEqual(options.properties, ['openDirectory']);
    return {canceled: false, filePaths: [folder]};
  };

  const notePath = join(data, 'projects', `${project}.ideas.md`);
  const settingsPath = join(data, 'projects', `${project}.json`);
  const isSharedOnDisk = async () => JSON.parse(await readFile(settingsPath, 'utf8')).ideas_in_context === true;
  const waitNote = (target, text, shared) => expectPage(target, 'the expected note and sharing setting',
    ({notes, visible}, text, shared) => {
      const editor = notes?.querySelector('textarea');
      const sharing = notes?.querySelector('input[type="checkbox"]');
      return visible(editor) && editor.value === text && sharing?.checked === shared;
    }, text, shared);
  const edit = async (target, text, shared) => {
    mouseClick(target, await expectPage(target, 'a writable note', ({notes, point}) => {
      const editor = notes?.querySelector('textarea');
      return editor && !editor.readOnly && point(editor);
    }));
    await expectPage(target, 'the notes editor to have focus', ({notes}) => document.activeElement === notes?.querySelector('textarea'));
    pressKey(target, 'A', ['control']);
    await expectPage(target, 'the whole previous note selected', ({notes}) => {
      const editor = notes?.querySelector('textarea');
      return editor && editor.selectionStart === 0 && editor.selectionEnd === editor.value.length;
    });
    await target.insertText(text);
    await waitNote(target, text, shared);
  };
  const toggleSharing = async (target, text, shared) => {
    mouseClick(target, await expectPage(target, 'the Notes sharing setting', ({notes, point}) =>
      point(notes?.querySelector('input[type="checkbox"]'))));
    await waitNote(target, text, shared);
  };
  const openNotes = async () => {
    if (await evaluate(contents, ({tabFor, visible}) => visible(tabFor('notes')))) return;
    await clickButton(contents, 'Arrange layout', {pane: 'chat'});
    await clickButton(contents, 'Split horizontally', 'menu');
    await clickButton(contents, 'Notes', 'menu');
  };
  const hideNotes = async () => {
    await clickButton(contents, 'Close Notes', {pane: 'notes'});
    await expectPage(contents, 'Notes removed from the layout without closing the workspace', ({notes, tabFor, visible}) =>
      !tabFor('notes') && !visible(notes) && visible(tabFor('chat')));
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
    await clickButton(contents, 'Keep editing', 'notesCloseDialog');
    await expectPage(contents, 'the close prompt dismissed', ({notesCloseDialog, visible}) => !visible(notesCloseDialog));
  };
  const detach = async () => {
    await clickButton(contents, 'Open in a window', {pane: 'notes'});
    const child = await waitFor(() => BrowserWindow.getAllWindows().find(other => other !== window),
      () => 'Notes did not open in its own window');
    await waitNote(child.webContents, saved, false);
    return child;
  };

  await openNotes();
  await clickButton(contents, 'Choose project folder…', 'notes');
  await waitNote(contents, phase === 'save' ? '' : saved, false);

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
    pressKey(contents, 'Escape');
    await expectPage(contents, 'Escape kept the sharing-only draft open', ({notesCloseDialog, visible}) => !visible(notesCloseDialog));
    await waitNote(contents, saved, true);
    await edit(contents, 'Discard this text', true);
    await hideNotes();
    window.close();
    await expectPrompt();
    await screenshotPrompt('notes-hidden-close');
    expectExit();
    await clickButton(contents, 'Discard', 'notesCloseDialog');
    return;
  }

  await edit(contents, original, false);
  await clickButton(contents, 'Save', 'notes');
  await expectPage(contents, 'the baseline save completed', ({notes}) => notes?.innerText.includes('All changes saved'));
  assert.equal(await readFile(notePath, 'utf8'), original);
  await writeFile(notePath, external);
  const draft = 'Copy this draft before reloading';
  await edit(contents, draft, false);
  await clickButton(contents, 'Save', 'notes');
  await expectPage(contents, 'a stale warning without an IPC prefix and a named replacement action', ({notes, button, ready}) => {
    const warning = notes?.querySelector('[role="alert"]')?.innerText ?? '';
    return warning.includes('changed on disk') && /replac/i.test(warning) && /unsaved/i.test(warning) &&
      !warning.includes('omgui:') && ready(button('Reload saved notes', notes));
  });
  assert.equal(await readFile(notePath, 'utf8'), external, 'stale Save must not overwrite the external edit');
  await clipboard.writeText('Isolated Notes clipboard before copy');
  const editorPoint = await expectPage(contents, 'the stale draft is still editable', ({notes, point}) => {
    const editor = notes?.querySelector('textarea');
    return editor && !editor.readOnly && point(editor);
  });
  mouseClick(contents, editorPoint);
  pressKey(contents, 'A', ['control']);
  await expectPage(contents, 'the focused editor with the full local draft selected', ({notes}, draft) => {
    const editor = notes?.querySelector('textarea');
    return !!editor && document.activeElement === editor && editor.value === draft &&
      editor.selectionStart === 0 && editor.selectionEnd === draft.length;
  }, draft);
  contents.copy();
  await waitFor(async () => (await clipboard.readText()) === draft, () => 'Could not copy the stale draft');
  await screenshot(contents, 'notes-stale');

  await writeFile(notePath, original);
  await clickButton(contents, 'Save', 'notes');
  await expectPage(contents, 'retry cleared the conflict', ({notes}) =>
    notes?.innerText.includes('All changes saved') && !notes.querySelector('[role="alert"]'));
  assert.equal(await readFile(notePath, 'utf8'), draft);
  await edit(contents, original, false);
  await clickButton(contents, 'Save', 'notes');
  await expectPage(contents, 'later edits use the revision from the retry', ({notes}) =>
    notes?.innerText.includes('All changes saved'));
  assert.equal(await readFile(notePath, 'utf8'), original);

  await writeFile(notePath, external);
  await edit(contents, draft, false);
  await clickButton(contents, 'Save', 'notes');
  await expectPage(contents, 'a fresh conflict before reloading', ({notes}) =>
    notes?.querySelector('[role="alert"]')?.innerText.includes('changed on disk'));
  await clickButton(contents, 'Reload saved notes', 'notes');
  await waitNote(contents, external, false);

  await edit(contents, hiddenDraft, false);
  await toggleSharing(contents, hiddenDraft, true);
  await hideNotes();
  window.close();
  window.close();
  await expectPrompt();
  await writeFile(notePath, newer);
  await clickButton(contents, 'Save', 'notesCloseDialog');
  await expectPage(contents, 'the hidden-draft close conflict kept the decision open', ({notesCloseDialog}) =>
    notesCloseDialog?.innerText.includes('changed on disk'));
  assert.equal(await readFile(notePath, 'utf8'), newer);
  assert.equal(await isSharedOnDisk(), false, 'a failed close-save must not enable note sharing');
  await keepEditing();
  await openNotes();
  await waitNote(contents, hiddenDraft, true);
  await clickButton(contents, 'Reload saved notes', 'notes');
  await waitNote(contents, newer, false);

  await edit(contents, saved, false);
  const backup = `${notePath}.held`;
  await rename(notePath, backup);
  await mkdir(notePath);
  window.close();
  await expectPrompt();
  await clickButton(contents, 'Save', 'notesCloseDialog');
  await expectPage(contents, 'the close save failed without discarding the draft', ({notesCloseDialog}) =>
    !!notesCloseDialog?.querySelector('[role="alert"]'));
  await keepEditing();
  await waitNote(contents, saved, false);
  await rmdir(notePath);
  await rename(backup, notePath);

  const child = await detach();
  child.close();
  await waitFor(() => child.isDestroyed(), () => 'Closing the detached Notes window did not reattach it');
  window.focus();
  contents.focus();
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
  await clickButton(contents, 'Save', 'notesCloseDialog');
}
