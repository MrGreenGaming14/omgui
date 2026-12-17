import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdir, readFile, rename, symlink, writeFile} from 'node:fs/promises';
import {dirname, join} from 'node:path';
import {orchard, station, standaloneProjectSmoke, repairedProjectSmoke} from '../../../../tooling/driver/fixtures/codex.mjs';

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
  const {chooseByKeyboard, click, clickAndType, clickButton, clickTab, expectPage, focusButtonByKeyboard, press, protocolFrames, screenshot, typeMessage, waitFor} = ui;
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

  const contextIs = ({visible}, cwd) =>
    [...document.querySelectorAll('[aria-label="Session context"]')].some(context => visible(context) && context.innerText.includes(cwd));
  const expectContext = path => expectPage(contents, `working folder ${path}`, contextIs, path);
  const editor = ({composer}) => composer;
  const submit = entry => press(contents, 'Enter', {in: editor,
    until: ({hasMessage}, reply) => hasMessage(reply), untilArgs: [entry.reply]});
  const send = async entry => {
    await click(contents, 'the ready chat composer', ({button, composer, ready}) =>
      ready(button('Start session')) && composer);
    await typeMessage(contents, entry.prompt);
    await submit(entry);
  };
  const rowAction = async (kind, label, action, options) => {
    await focusButtonByKeyboard(contents, label, 'nav');
    const name = `${kind} actions: ${label}`;
    const toggle = await expectPage(contents, 'inline or overflow row actions', ({button, nav, point}, name, action) => {
      if (point(button(action, nav))) return 'open';
      return point(button(name, nav)) && 'closed';
    }, name, action);
    if (toggle === 'closed') await clickButton(contents, name, 'nav', {
      until: ({button, nav, ready}, action) => ready(button(action, nav)), untilArgs: [action],
    });
    await clickButton(contents, action, 'nav', options);
  };
  const selectChat = async (entry, group) => {
    if (group !== 'Recents') {
      if (await expectPage(contents, `the ${group} project group`, ({button, nav}, name) =>
        button(name, nav)?.getAttribute('aria-expanded'), group) === 'false') {
        await chooseByKeyboard(contents, group, 'nav', {until: ({button, nav}, name) =>
          button(name, nav)?.getAttribute('aria-expanded') === 'true'});
      }
      await expectPage(contents, `the expanded ${group} project group`, ({button, nav}, name) =>
        button(name, nav)?.getAttribute('aria-expanded') === 'true', group);
    }
    await expectPage(contents, `the ${entry.prompt} chat in ${group}`, ({button, nav, ready}, title, group) =>
      ready(button(title, nav?.querySelector(`section[aria-label="${group}"]`) ?? null)), entry.prompt, group);
    await chooseByKeyboard(contents, entry.prompt, 'nav', {until: ({button, nav}, title, group) =>
      button(title, nav?.querySelector(`section[aria-label="${group}"]`) ?? null)?.getAttribute('aria-current') === 'true',
    untilArgs: [entry.prompt, group]});
  };
  const toolsShow = ({visible}, correct, wrong, diff = false) => {
    const panel = document.querySelector(`[aria-label="${diff ? 'Changed files' : 'Project folder'}"]`);
    return visible(panel) && panel.innerText.includes(correct) && !panel.innerText.includes(wrong);
  };
  const tools = (correct, wrong, diff = false) => expectPage(contents, `${correct} but not ${wrong} in ${diff ? 'Diff' : 'Files'}`,
    toolsShow, correct, wrong, diff);
  const recordedStarts = async () => (await protocolFrames(root)).filter(frame => frame.method === 'thread/start').map(frame => frame.params.cwd);

  if (!restart) {
    window.setContentSize(720, 800);
    await expectPage(contents, 'first-run working folder guidance', ({visible}) =>
      [...document.querySelectorAll('[aria-label="Session context"]')].some(context => visible(context) && /choose.*folder/i.test(context.innerText)));
    await chooseByKeyboard(contents, 'Projects', null, {until: ({projectDialog}) => Boolean(projectDialog)});
    const create = async (name, folder, entry) => {
      await chooseByKeyboard(contents, 'New project', 'projectDialog', {until: () =>
        Boolean(document.querySelector('[aria-label="New project"] input'))});
      await clickAndType(contents, '[aria-label="New project"] input', name);
      nextFolder = {title: 'Choose a project folder', folder};
      await clickButton(contents, 'Choose…', 'projectDialog');
      await clickButton(contents, 'Create project', 'projectDialog', {until: ({projectDialog}, cwd) =>
        projectDialog?.querySelector('[aria-label^="Project "]')?.innerText.includes(cwd), untilArgs: [folder]});
      await chooseByKeyboard(contents, 'New chat', 'projectDialog', {until: ({projectDialog}) => !projectDialog});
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
    await clickButton(contents, 'Files', 'menu', {until: toolsShow, untilArgs: [changed.station, changed.orchard]});
    await selectChat(orchard, alpha);
    await tools(changed.orchard, changed.station);
    await expectContext(original);

    await clickButton(contents, 'Add tile', {pane: 'files'});
    await clickButton(contents, 'Diff', 'menu', {until: toolsShow, untilArgs: [changed.orchard, changed.station, true]});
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
    await clickButton(contents, 'Refresh diff', null, {until: ({paneFor}) =>
      paneFor('diff')?.innerText.includes('not a Git repository')});
    await rename(saved, metadata);
    const git = (...args) => execFileSync('git', args, {cwd: stationFolder,
      env: {...process.env, GIT_CONFIG_NOSYSTEM: '1'}});
    git('add', changed.station, 'loose file.txt');
    git('-c', 'user.name=Smoke', '-c', 'user.email=smoke@example.invalid', 'commit', '--quiet', '-m', 'Clean fixture');
    await clickButton(contents, 'Refresh diff', null, {until: ({paneFor}) =>
      paneFor('diff')?.innerText.includes('Working tree is clean.')});

    await selectChat(standaloneProjectSmoke, 'Recents');
    await expectContext(standalone);
    await expectPage(contents, 'Diff no longer shows the previous project for a standalone recent', ({paneFor, visible}) => {
      const diff = paneFor('diff');
      return visible(diff) && /registered|not available/i.test(diff.innerText) && !diff.querySelector('[aria-label="Changed files"]');
    });
    await clickTab(contents, 'files', {until: ({paneFor, visible}) => {
      const files = paneFor('files');
      return visible(files) && /registered|not available/i.test(files.innerText) && !files.querySelector('[aria-label="Project folder"]');
    }});
    await selectChat(station, beta);
    await tools(changed.station, changed.orchard);
    const move = async destination => {
      await rowAction('Session', station.prompt, `Move to project: ${station.prompt}`, {
        until: () => Boolean(document.querySelector('dialog[open][aria-label="Move to project"]')),
      });
      await click(contents, 'destination project selector', () =>
        document.querySelector('dialog[open][aria-label="Move to project"] [role="combobox"]'),
        {until: ({visible}) => [...document.querySelectorAll('[role="option"]')].some(visible)});
      await click(contents, `destination ${destination}`, ({visible}, name) =>
        [...document.querySelectorAll('[role="option"]')].find(option => visible(option) && option.innerText.trim() === name),
        {args: [destination], until: ({button, ready}) => ready(button('Move session'))});
      await clickButton(contents, 'Move session', null, {until: () => !document.querySelector('dialog[open][aria-label="Move to project"]')});
    };
    await move(alpha);
    await expectPage(contents, 'Files refuses the moved chat’s mismatched cwd', ({paneFor}) =>
      paneFor('files')?.innerText.includes('Project folder is unavailable') && !paneFor('files').querySelector('[aria-label="Project folder"]'));
    await clickTab(contents, 'diff', {until: ({paneFor}) =>
      paneFor('diff')?.innerText.includes('no longer matches') && !paneFor('diff').querySelector('[aria-label="Changed files"]')});
    await move(beta);
    await expectPage(contents, 'original clean checkout after moving back', ({paneFor}) =>
      paneFor('diff')?.innerText.includes('Working tree is clean.'));
    await clickTab(contents, 'files', {until: toolsShow, untilArgs: [changed.station, changed.orchard]});
    return;
  }

  await selectChat(station, beta);
  await rowAction('Project', alpha, `New session in project: ${alpha}`, {until: contextIs, untilArgs: [original]});
  await click(contents, 'the composer for the unavailable project', editor);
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
    await press(contents, 'Enter', {in: editor});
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
  await submit(repairedProjectSmoke);
  await expectContext(replacement);
  assert.deepEqual(await recordedStarts(), [original, stationFolder, standalone, replacement]);
  await clickTab(contents, 'diff', {until: toolsShow, untilArgs: [changed.orchard, changed.station, true]});
  await clickTab(contents, 'files', {until: toolsShow, untilArgs: [changed.orchard, changed.station]});
  await selectChat(orchard, alpha);
  await expectContext(original);
  await expectPage(contents, 'the old chat does not acquire the replacement Files root', ({paneFor}) =>
    !!paneFor('files')?.querySelector('[role="alert"]') && !paneFor('files')?.querySelector('[aria-label="Project folder"]'));
  await clickTab(contents, 'diff', {until: ({paneFor}) =>
    !!paneFor('diff')?.querySelector('[role="alert"]') && !paneFor('diff')?.querySelector('[aria-label="Changed files"]')});
}
