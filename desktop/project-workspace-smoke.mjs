import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdir, readFile, rename, symlink, writeFile} from 'node:fs/promises';
import {dirname, join} from 'node:path';
import {orchard, station, standaloneProjectSmoke, repairedProjectSmoke} from './smoke-codex.mjs';

const alpha = 'Orchard';
const beta = 'Station';
const changed = {orchard: 'orchard-only.txt', station: 'station-only.txt'};
export const projectReplacement = root => join(root, 'orchard-replacement');

export async function seedProjectWorktrees(root, env) {
  const windows = process.platform === 'win32';
  const git = windows ? execFileSync('where.exe', ['git.exe'], {encoding: 'utf8'}).split(/\r?\n/)[0] : '/usr/bin/git';
  if (windows) env.PATH += `;${dirname(git)}`;
  else await symlink(git, join(root, 'bin', 'git'));
  await Promise.all([
    mkdir(join(root, 'standalone')),
    ...Object.entries(changed).map(async ([name, file]) => {
      const cwd = join(root, name);
      const run = (...args) => execFileSync(git, args, {
        cwd, env: {...env, GIT_CONFIG_NOSYSTEM: '1', LC_ALL: 'C'},
      });
      run('init', '--quiet');
      await writeFile(join(cwd, file), `Committed ${name}\n`);
      await writeFile(join(cwd, 'old name.txt'), 'Original\n');
      await writeFile(join(cwd, '.gitignore'), '.smoke-codex-thread\n');
      run('add', file, 'old name.txt', '.gitignore');
      run('-c', 'user.name=Smoke', '-c', 'user.email=smoke@example.invalid', 'commit', '--quiet', '-m', 'Fixture');
      await writeFile(join(cwd, file), `Indexed ${name}\n`);
      await writeFile(join(cwd, 'cargo.bin'), Buffer.from([0, 1]));
      run('add', file, 'cargo.bin');
      run('mv', 'old name.txt', 'new name.txt');
      await writeFile(join(cwd, file), `Changed ${name}\n`);
      await writeFile(join(cwd, 'loose file.txt'), 'Untracked\n');
    }),
  ]);
}

export async function exerciseProjectWorkspace(window, dialog, consent, ui, root, restart) {
  const {clickButton, clickTab, expectPage, focusButtonByKeyboard, mouseClick, pressKey, protocolFrames, screenshot, typeMessage, waitFor} = ui;
  const contents = window.webContents;
  const original = join(root, 'orchard');
  const stationFolder = join(root, 'station');
  const standalone = join(root, 'standalone');
  const replacement = projectReplacement(root);
  let nextFolder;
  dialog.showOpenDialog = async (parent, {title, properties}) => {
    assert.equal(parent, window);
    assert.deepEqual(properties, ['openDirectory']);
    assert.equal(title, nextFolder?.title, 'A project must not use the standalone chooser');
    const folder = nextFolder.folder;
    nextFolder = undefined;
    return {canceled: folder === null, filePaths: folder === null ? [] : [folder]};
  };

  const expectContext = path => expectPage(contents, `working folder ${path}`, ({visible}, cwd) =>
    [...document.querySelectorAll('[aria-label="Session context"]')].some(context => visible(context) && context.innerText.includes(cwd)), path);
  const expectReply = entry => expectPage(contents, `the reply to ${entry.prompt}`, ({hasMessage}, reply) => hasMessage(reply), entry.reply);
  const send = async entry => {
    mouseClick(contents, await expectPage(contents, 'the ready chat composer', ({button, composer, point, ready}) =>
      ready(button('Start session')) ? point(composer) : null));
    await typeMessage(contents, entry.prompt);
    pressKey(contents, 'Enter');
    await expectReply(entry);
  };
  const activateSidebarButton = async label => {
    await focusButtonByKeyboard(contents, label, 'nav');
    pressKey(contents, 'Enter');
  };
  const rowAction = async (kind, label, action) => {
    await focusButtonByKeyboard(contents, label, 'nav');
    const toggle = await expectPage(contents, 'inline or overflow row actions', ({button, nav, point}, name, action) => {
      const control = button(name, nav);
      if (point(button(action, nav))) return {open: true};
      const target = point(control);
      return target && {target};
    }, `${kind} actions: ${label}`, action);
    if (toggle.target) mouseClick(contents, toggle.target);
    await clickButton(contents, action, 'nav');
  };
  const selectChat = async (entry, group) => {
    if (group !== 'Recents') {
      if (await expectPage(contents, `the ${group} project group`, ({button, nav}, name) =>
        button(name, nav)?.getAttribute('aria-expanded'), group) === 'false') {
        await activateSidebarButton(group);
      }
      await expectPage(contents, `the expanded ${group} project group`, ({button, nav}, name) =>
        button(name, nav)?.getAttribute('aria-expanded') === 'true', group);
    }
    await expectPage(contents, `the ${entry.prompt} chat in ${group}`, ({button, nav, ready}, title, group) =>
      ready(button(title, nav?.querySelector(`section[aria-label="${group}"]`) ?? null)), entry.prompt, group);
    await activateSidebarButton(entry.prompt);
    await expectPage(contents, `the active ${entry.prompt} chat in ${group}`, ({button, nav}, title, group) =>
      button(title, nav?.querySelector(`section[aria-label="${group}"]`) ?? null)?.getAttribute('aria-current') === 'true',
    entry.prompt, group);
  };
  const tools = (correct, wrong, diff = false) => expectPage(contents, `${correct} but not ${wrong} in ${diff ? 'Diff' : 'Files'}`,
    ({visible}, {correct, wrong, diff}) => {
      const panel = document.querySelector(`[aria-label="${diff ? 'Changed files' : 'Project folder'}"]`);
      return visible(panel) && panel.innerText.includes(correct) && !panel.innerText.includes(wrong);
    }, {correct, wrong, diff});
  const recordedStarts = async () => (await protocolFrames(root)).filter(frame => frame.method === 'thread/start').map(frame => frame.params.cwd);

  if (!restart) {
    window.setContentSize(720, 800); // Projects must also be reachable in the compact workspace.
    await expectPage(contents, 'first-run working folder guidance', ({visible}) =>
      [...document.querySelectorAll('[aria-label="Session context"]')].some(context => visible(context) && /choose.*folder/i.test(context.innerText)));
    await focusButtonByKeyboard(contents, 'Projects');
    pressKey(contents, 'Enter');
    const create = async (name, folder, entry) => {
      await clickButton(contents, 'New project', 'projectDialog');
      const nameField = await expectPage(contents, 'the project name field', ({point}) =>
        point(document.querySelector('[aria-label="New project"] input')));
      mouseClick(contents, nameField);
      await contents.insertText(name);
      nextFolder = {title: 'Choose a project folder', folder};
      await clickButton(contents, 'Choose…', 'projectDialog');
      await clickButton(contents, 'Create project', 'projectDialog');
      // The detail header gains a folder row once its overview loads, moving
      // New chat. Wait for the loaded view and activate the focused control.
      await expectPage(contents, `the loaded ${name} project overview`, ({projectDialog}, cwd) =>
        projectDialog?.querySelector('[aria-label^="Project "]')?.innerText.includes(cwd), folder);
      await focusButtonByKeyboard(contents, 'New chat', 'projectDialog');
      pressKey(contents, 'Enter');
      await expectPage(contents, 'Projects to close after choosing New chat', ({projectDialog}) => !projectDialog);
      await expectContext(folder);
      await send(entry);
    };
    await create(alpha, original, orchard);
    window.setContentSize(1280, 800);
    await clickButton(contents, 'New session', 'nav');
    await clickButton(contents, 'Projects');
    await create(beta, stationFolder, station);

    await clickButton(contents, 'New session', 'nav');
    nextFolder = {title: 'Choose a working folder for this chat', folder: standalone};
    await send(standaloneProjectSmoke);
    assert.deepEqual(await recordedStarts(), [original, stationFolder, standalone]);
    const stationSnapshot = () => Promise.all(['.git/index', changed.station, 'new name.txt', 'cargo.bin', 'loose file.txt']
      .map(file => readFile(join(stationFolder, file))));
    const before = await stationSnapshot();
    await selectChat(station, beta);
    await clickButton(contents, 'Add tile', {pane: 'chat'});
    await clickButton(contents, 'Split right', 'menu');
    await clickButton(contents, 'Files', 'menu');
    await tools(changed.station, changed.orchard);
    await selectChat(orchard, alpha);
    await tools(changed.orchard, changed.station);
    await expectContext(original);

    await clickButton(contents, 'Add tile', {pane: 'files'});
    await clickButton(contents, 'Diff', 'menu');
    await tools(changed.orchard, changed.station, true);
    await selectChat(station, beta);
    await tools(changed.station, changed.orchard, true);
    await expectContext(stationFolder);
    await expectPage(contents, 'separate index and worktree comparisons, rename, binary and untracked paths', () => {
      const group = label => document.querySelector(`[aria-label="Changed files"] [aria-label="${label}"]`)?.textContent ?? '';
      const staged = group('Staged'), unstaged = group('Unstaged');
      return staged.includes('Committed station') && staged.includes('Indexed station') && !staged.includes('Changed station') &&
        staged.includes('Renamed: old name.txt → new name.txt') && staged.includes('Binary file') &&
        unstaged.includes('Indexed station') && unstaged.includes('Changed station') && !unstaged.includes('Committed station') &&
        group('Untracked').includes('loose file.txt');
    });
    await screenshot(contents, 'project-workspace-diff');
    assert.deepEqual(await stationSnapshot(), before);
    const metadata = join(stationFolder, '.git');
    const saved = join(root, 'station-metadata');
    await rename(metadata, saved);
    await clickButton(contents, 'Refresh diff');
    await expectPage(contents, 'no parent repository fallback', ({paneFor}) =>
      paneFor('diff')?.innerText.includes('not a Git repository'));
    await rename(saved, metadata);
    // Commit fixture changes outside the app, then refresh the same open tile.
    const git = (...args) => execFileSync('git', args, {cwd: stationFolder,
      env: {...process.env, GIT_CONFIG_NOSYSTEM: '1'}});
    git('add', changed.station, 'loose file.txt');
    git('-c', 'user.name=Smoke', '-c', 'user.email=smoke@example.invalid', 'commit', '--quiet', '-m', 'Clean fixture');
    await clickButton(contents, 'Refresh diff');
    await expectPage(contents, 'a clean checkout', ({paneFor}) =>
      paneFor('diff')?.innerText.includes('Working tree is clean.'));

    await selectChat(standaloneProjectSmoke, 'Recents');
    await expectContext(standalone);
    await expectPage(contents, 'Diff no longer shows the previous project for a standalone recent', ({paneFor, visible}) => {
      const diff = paneFor('diff');
      return visible(diff) && /registered|not available/i.test(diff.innerText) && !diff.querySelector('[aria-label="Changed files"]');
    });
    await clickTab(contents, 'files');
    await expectPage(contents, 'Files no longer shows the previous project for a standalone recent', ({paneFor, visible}) => {
      const files = paneFor('files');
      return visible(files) && /registered|not available/i.test(files.innerText) && !files.querySelector('[aria-label="Project folder"]');
    });
    await selectChat(station, beta);
    await tools(changed.station, changed.orchard);
    const move = async destination => {
      await rowAction('Session', station.prompt, `Move to project: ${station.prompt}`);
      mouseClick(contents, await expectPage(contents, 'destination project selector', ({point}) =>
        point(document.querySelector('dialog[open][aria-label="Move to project"] [role="combobox"]'))));
      mouseClick(contents, await expectPage(contents, `destination ${destination}`, ({point, visible}, name) =>
        point([...document.querySelectorAll('[role="option"]')].find(option => visible(option) && option.innerText.trim() === name)), destination));
      await clickButton(contents, 'Move session');
      await expectPage(contents, 'session move to finish', () => !document.querySelector('dialog[open][aria-label="Move to project"]'));
    };
    await move(alpha);
    await expectPage(contents, 'Files refuses the moved chat’s mismatched cwd', ({paneFor}) =>
      paneFor('files')?.innerText.includes('Project folder is unavailable') && !paneFor('files').querySelector('[aria-label="Project folder"]'));
    await clickTab(contents, 'diff');
    await expectPage(contents, 'Diff refuses the moved chat’s mismatched cwd', ({paneFor}) =>
      paneFor('diff')?.innerText.includes('no longer matches') && !paneFor('diff').querySelector('[aria-label="Changed files"]'));
    await move(beta);
    await expectPage(contents, 'original clean checkout after moving back', ({paneFor}) =>
      paneFor('diff')?.innerText.includes('Working tree is clean.'));
    await clickTab(contents, 'files');
    await tools(changed.station, changed.orchard);
    return;
  }

  // Start from the other checkout after a real application restart, with the
  // old project path absent and its registry still present.
  await selectChat(station, beta);
  await rowAction('Project', alpha, `New session in project: ${alpha}`);
  await expectContext(original);
  mouseClick(contents, await expectPage(contents, 'the composer for the unavailable project', ({composer, point}) => point(composer)));
  const {prompt} = repairedProjectSmoke;
  await typeMessage(contents, prompt);

  const assertDraft = repaired => expectPage(contents, 'the retained draft and the result of the missing-folder prompt',
    ({composer, button, ready}, text, result) =>
      composer?.value === text && document.activeElement === composer && ready(button('Start session')) &&
      composer?.closest('.composer-area')?.innerText.includes(result),
    prompt, repaired ? 'Review the new folder' : 'Your message remains in the draft');
  for (const [response, folder] of [[0, undefined], [1, null], [1, replacement]]) {
    if (response) nextFolder = {title: 'Choose a replacement project folder', folder};
    const i = consent.arm();
    pressKey(contents, 'Enter');
    const warning = await waitFor(() => consent.prompts[i], () => 'The missing configured folder did not prompt for repair');
    assert.equal(warning.options.title, 'Project folder unavailable');
    assert.ok(warning.options.message.includes(alpha));
    assert.ok(warning.options.detail.includes(original));
    assert.deepEqual(warning.options.buttons, ['Cancel', 'Choose replacement…']);
    warning.respond(response);
    if (response) await waitFor(() => nextFolder === undefined, () => 'Replacement folder picker did not open');
    if (folder === replacement) await expectContext(replacement);
    await assertDraft(folder === replacement);
    assert.deepEqual(await recordedStarts(), [original, stationFolder, standalone], 'Cancel or repair must not start a process');
  }
  await screenshot(contents, 'project-workspace-repair');
  pressKey(contents, 'Enter');
  await expectReply(repairedProjectSmoke);
  await expectContext(replacement);
  assert.deepEqual(await recordedStarts(), [original, stationFolder, standalone, replacement]);
  await clickTab(contents, 'diff');
  await tools(changed.orchard, changed.station, true);
  await clickTab(contents, 'files');
  await tools(changed.orchard, changed.station);
  await selectChat(orchard, alpha);
  await expectContext(original);
  await expectPage(contents, 'the old chat does not acquire the replacement Files root', ({paneFor}) =>
    !!paneFor('files')?.querySelector('[role="alert"]') && !paneFor('files')?.querySelector('[aria-label="Project folder"]'));
  await clickTab(contents, 'diff');
  await expectPage(contents, 'the old chat does not acquire the replacement Diff root', ({paneFor}) =>
    !!paneFor('diff')?.querySelector('[role="alert"]') && !paneFor('diff')?.querySelector('[aria-label="Changed files"]'));
}
