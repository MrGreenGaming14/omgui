import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {performance} from 'node:perf_hooks';
import {promisify} from 'node:util';

const exec = promisify(execFile);
const projectNames = ['Orchard', 'Station'];

export async function exercisePlugins(window, dialog, native, data, ui) {
  const {clickButton, expectPage, mouseClick, pressKey, screenshot} = ui;
  const {webContents: contents} = window;
  contents.on('console-message', event => {
    if (event.level === 'error') console.error('Gallery renderer:', event.message);
  });
  const root = process.env.OMGUI_SMOKE_ROOT;
  const proofRun = process.env.OMGUI_OPENCODE_PROOF_RUN;
  const paths = proofRun ? [join(proofRun, 'a'), join(proofRun, 'b')] : [join(root, 'orchard'), join(root, 'station')];
  const sources = ['v1', 'v2'].map(v => join(proofRun ? join(proofRun, 'sources') : root, `${v}.js`));
  const probeTimes = {};
  const probe = async phase => {
    if (!proofRun) return;
    const start = performance.now();
    const {stdout} = await exec('/usr/bin/python3', [process.env.OMGUI_OPENCODE_PROOF, proofRun, phase], {timeout: 40_000});
    probeTimes[phase] = Math.round(performance.now() - start);
    console.log(stdout.trim());
  };
  if (!proofRun) await Promise.all(sources.map(source => writeFile(source, 'export default async () => ({});\n')));
  const config = paths.map(path => join(path, 'opencode.jsonc'));
  // OpenCode itself adds this schema on first launch. Seed it so that the
  // native proof cannot be mistaken for a config write by the gallery.
  const original = '{\n  "$schema": "https://opencode.ai/config.json",\n  // Keep this unrelated option and comment.\n  "autoupdate": false,\n}\n';
  await Promise.all(config.map(file => writeFile(file, original, {flag: 'wx'})));
  await Promise.all(paths.map((path, index) => native.createProject(data, projectNames[index], path, '')));
  const capture = async name => {
    await contents.executeJavaScript('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
    await screenshot(contents, name);
  };
  await probe('baseline');

  const text = (description, value) => expectPage(contents, description, (_, value) => document.body.innerText.includes(value), value);
  const select = async (label, value) => {
    const key = await expectPage(contents, `the ${label} choice for ${value}`, ({visible}, label, value) => {
      const input = [...document.querySelectorAll('.tools-panel select')].find(input => visible(input) &&
        [...input.labels].some(node => node.firstChild?.textContent.trim() === label));
      const index = input && [...input.options].findIndex(option => option.value === value);
      if (index === undefined || index < 0) return null;
      input.focus();
      return index === 0 ? 'Home' : index === input.options.length - 1 ? 'End' : input.options[index].text[0].toLowerCase();
    }, label, value);
    // Choose in a single native keystroke: changing Project remounts this select.
    if (key.length === 1) contents.sendInputEvent({type: 'char', keyCode: key});
    else pressKey(contents, key);
    await expectPage(contents, `${label} set to ${value}`, (_, label, value) => [...document.querySelectorAll('.tools-panel select')]
      .some(input => input.value === value && [...input.labels].some(node => node.firstChild?.textContent.trim() === label)), label, value);
  };
  const install = async (source, scope) => {
    await clickButton(contents, 'Install by exact source');
    await expectPage(contents, 'focus in the source field', () =>
      [...(document.activeElement?.labels ?? [])].some(label => label.textContent.includes('Exact plugin source')));
    await contents.insertText(source);
    await clickButton(contents, scope === 'project' ? 'Project (this workspace)' : 'User (every project)');
    await clickButton(contents, 'Preview');
    await text('the native configuration preview', 'Preview · OpenCode');
  };
  const openRow = async (identity, scope) => {
    const point = await expectPage(contents, `${scope} row for ${identity}`, ({point}, identity, scope) => {
      const row = [...document.querySelectorAll('.tools-plugin-row')]
        .find(row => row.innerText.includes(identity) && row.innerText.includes(`scope ${scope}`));
      return point(row);
    }, identity, scope);
    mouseClick(contents, point);
  };
  const applied = async () => {
    await clickButton(contents, 'Confirm');
    await text('a successful config edit', 'Plugin action finished');
    await clickButton(contents, 'Done');
  };

  const originalDialog = dialog.showMessageBox;
  let accept = false;
  let reviews = 0;
  dialog.showMessageBox = async (_parent, options) => {
    assert.match(options.message, /OpenCode/);
    assert.match(options.detail, /native configuration/);
    assert.equal(options.defaultId, options.buttons.indexOf('Cancel'));
    assert.ok(options.buttons.includes('Apply change'));
    reviews++;
    return {response: options.buttons.indexOf(accept ? 'Apply change' : 'Cancel'), checkboxChecked: false};
  };
  try {
    await clickButton(contents, 'Configs', 'nav');
    await clickButton(contents, 'Tools & MCP');
    await clickButton(contents, 'Plugins');
    for (const harness of ['Codex', 'Claude Code', 'omp', 'Antigravity', 'OpenCode']) {
      await expectPage(contents, `the ${harness} card`, (_, name) =>
        [...document.querySelectorAll('.tools-card-head')].some(head => head.innerText.split(' · ')[0] === name), harness);
    }
    await select('Project', projectNames[0]);
    await select('Harness', 'opencode');
    await text('the available source guidance', 'OpenCode does not provide a browsable catalog here.');

    await install(sources[0], 'project');
    assert.equal(await readFile(config[0], 'utf8'), original, 'preview does not write config');
    await capture('opencode-preview');
    await clickButton(contents, 'Cancel');
    assert.equal(reviews, 0, 'renderer cancellation does not open the host dialog');
    assert.equal(await readFile(config[0], 'utf8'), original);
    await install(sources[0], 'project');
    await clickButton(contents, 'Confirm');
    await text('host cancellation feedback', 'The plugin action was cancelled.');
    assert.equal(reviews, 1);
    assert.equal(await readFile(config[0], 'utf8'), original, 'host cancellation does not write config');

    accept = true;
    const installStart = performance.now();
    await install(sources[0], 'project');
    await applied();
    await text('configured, not loaded', 'configured; load not verified');
    const installMs = Math.round(performance.now() - installStart);
    await probe('v1');
    await clickButton(contents, 'Refresh plugins');
    const search = await expectPage(contents, 'the shared gallery search', ({point}) =>
      point(document.querySelector('.tools-search')));
    mouseClick(contents, search);
    await contents.insertText('not-the-fixture');
    await expectPage(contents, 'search filters the configured row', () =>
      document.querySelector('.tools-search')?.value === 'not-the-fixture' && !document.querySelector('.tools-plugin-row'));
    pressKey(contents, 'A', ['control']);
    await contents.insertText('v1.js');
    await text('search finds the configured plugin by name', 'configured; load not verified');
    pressKey(contents, 'A', ['control']);
    pressKey(contents, 'Backspace');
    await select('State', 'configured');
    await openRow('v1.js', 'project');
    await text('OpenCode native toggle limitation', 'Disable unavailable');
    await capture('opencode-configured');

    await clickButton(contents, 'Update');
    await expectPage(contents, 'focus in the replacement source', () =>
      [...(document.activeElement?.labels ?? [])].some(label => label.textContent.includes('Replacement source')));
    await contents.insertText(sources[1]);
    await clickButton(contents, 'Preview');
    await text('the replacement source in the preview', 'v2.js');
    await applied();
    await probe('v2');
    await select('Project', projectNames[1]);
    await select('Harness', 'opencode');
    await expectPage(contents, 'project B has no configured copy', () =>
      document.body.innerText.includes('Shows local `plugin` declarations') && !document.querySelector('.tools-plugin-row'));
    assert.equal(await readFile(config[1], 'utf8'), original);
    await capture('opencode-other-project');

    await select('Project', projectNames[0]);
    await openRow('v2.js', 'project');
    await clickButton(contents, 'Remove');
    await text('a removal preview', 'Preview · OpenCode');
    const before = await readFile(config[0], 'utf8');
    const externalChange = before.replace('"autoupdate": false', '"autoupdate": true');
    assert.notEqual(externalChange, before);
    await writeFile(config[0], externalChange);
    await clickButton(contents, 'Confirm');
    await text('a stale plan fails rather than succeeding', 'Plugin action failed');
    assert.equal(await readFile(config[0], 'utf8'), externalChange);
    await clickButton(contents, 'Done');
    await openRow('v2.js', 'project');
    await clickButton(contents, 'Remove');
    await text('a fresh removal preview', 'Preview · OpenCode');
    await applied();
    await probe('removed');
    const after = await readFile(config[0], 'utf8');
    assert.match(after, /Keep this unrelated option and comment/);
    assert.match(after, /"autoupdate": true/);
    assert.doesNotMatch(after, /v[12]\.js/);
    assert.equal(await readFile(config[1], 'utf8'), original);

    await select('Project', '');
    await install('@example/orchard@1.2.3', 'user');
    await applied();
    await openRow('@example/orchard', 'user');
    await text('the configured npm pin', 'version 1.2.3');
    await clickButton(contents, 'Remove');
    await text('the user removal preview', 'Preview · OpenCode');
    await applied();
    assert.equal(await readFile(config[0], 'utf8'), after);
    assert.equal(await readFile(config[1], 'utf8'), original);
    console.log(`Plugins measurements: UI install through refreshed listing ${installMs} ms; two-project native probe wall times ${JSON.stringify(probeTimes)}`);
  } finally {
    dialog.showMessageBox = originalDialog;
  }

  pressKey(contents, 'Escape');
  await clickButton(contents, 'Settings', 'nav');
  const toggle = async checked => {
    await expectPage(contents, `TokenMunchers setting ${checked ? 'on' : 'off'}`, ({settings}, checked) => {
      const section = [...(settings?.querySelectorAll('section.preferences-group') ?? [])]
        .find(section => section.querySelector('h3')?.innerText === 'TokenMunchers');
      const input = section?.querySelector('input[type="checkbox"]');
      if (input?.checked !== checked || input.disabled) return false;
      section.scrollIntoView({block: 'nearest', behavior: 'instant'});
      input.focus({preventScroll: true});
      return document.activeElement === input;
    }, checked);
    pressKey(contents, 'Space');
  };
  const saved = async enabled => {
    await text('the saved setting', 'Setting saved.');
    const settings = JSON.parse(await native.preferencesSettings(data));
    assert.equal(settings.tokenmunchersUsage, enabled);
  };
  assert.equal(JSON.parse(await native.preferencesSettings(data)).tokenmunchersUsage, false);
  await toggle(false);
  await saved(true);
  await capture('tokenmunchers-opt-in');
  await toggle(true);
  await saved(false);
  assert.doesNotMatch(await readFile(join(data, 'config.toml'), 'utf8'), /tokenmunchers_usage/);
}
