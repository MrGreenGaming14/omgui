import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {performance} from 'node:perf_hooks';
import {promisify} from 'node:util';

const exec = promisify(execFile);
const projectNames = ['Orchard', 'Station'];

export async function exercisePlugins(window, dialog, native, data, ui) {
  const {click, clickAndType, clickButton, expectPage, focusElement, press, screenshot, type} = ui;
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
  const original = '{\n  "$schema": "https://opencode.ai/config.json",\n  // Keep this unrelated option and comment.\n  "autoupdate": false,\n}\n';
  await Promise.all(config.map(file => writeFile(file, original, {flag: 'wx'})));
  await Promise.all(paths.map((path, index) => native.createProject(data, projectNames[index], path, '')));
  const capture = async name => {
    await contents.executeJavaScript('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
    await screenshot(contents, name);
  };
  await probe('baseline');

  const includesText = (_, value) => document.body.innerText.includes(value);
  const shows = value => ({until: includesText, untilArgs: [value]});
  const text = (description, value) => expectPage(contents, description, includesText, value);
  const select = async (label, value) => {
    const choice = ({visible}, label, value) => [...document.querySelectorAll('.tools-panel select')].find(input =>
      visible(input) && [...input.labels].some(node => node.firstChild?.textContent.trim() === label) &&
      [...input.options].some(option => option.value === value));
    const args = [label, value];
    const key = await focusElement(contents, label, choice, {args, until: (_, label, value) => {
      const input = document.activeElement;
      if (!document.hasFocus() || ![...input.labels].some(node => node.firstChild?.textContent.trim() === label)) return null;
      const index = [...input.options].findIndex(option => option.value === value);
      if (index < 0) return null;
      return index === 0 ? 'Home' : index === input.options.length - 1 ? 'End' : input.options[index].text[0].toLowerCase();
    }});
    await press(contents, key, {in: choice, args, char: key.length === 1 ? key : undefined,
      until: (_, label, value) => [...document.querySelectorAll('.tools-panel select')]
        .some(input => input.value === value && [...input.labels].some(node => node.firstChild?.textContent.trim() === label))});
  };
  const enterSource = async (action, label, source) => {
    await clickButton(contents, action, undefined, {until: (_, label) => [...(document.activeElement?.labels ?? [])]
      .some(node => node.textContent.includes(label)), untilArgs: [label]});
    await type(contents, label, (_, label) => [...document.querySelectorAll('label')]
      .find(node => node.control === document.activeElement && node.textContent.includes(label))?.control,
    source, {args: [label]});
  };
  const install = async (source, scope) => {
    await enterSource('Install by exact source', 'Exact plugin source', source);
    await clickButton(contents, scope === 'project' ? 'Project (this workspace)' : 'User (every project)');
    await clickButton(contents, 'Preview', undefined, shows('Preview · OpenCode'));
  };
  const openRow = (identity, scope, options) => click(contents, `${scope} row for ${identity}`, (_, identity, scope) =>
    [...document.querySelectorAll('.tools-plugin-row')]
      .find(row => row.innerText.includes(identity) && row.innerText.includes(`scope ${scope}`)),
    {args: [identity, scope], ...options});
  const dismissOutcome = async () => {
    await clickButton(contents, 'Done', undefined, {
      until: ({button}) =>
        !button('Done', document.querySelector('.tools-panel')),
    });
  };
  const applied = async () => {
    await clickButton(contents, 'Confirm', undefined, shows('Plugin action finished'));
    await dismissOutcome();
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
    await clickButton(contents, 'Confirm', undefined, shows('The plugin action was cancelled.'));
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
    await clickAndType(contents, '.tools-search', 'not-the-fixture', {
      until: () =>
        document.querySelector('.tools-search')?.value === 'not-the-fixture' && !document.querySelector('.tools-plugin-row'),
    });
    const search = () => document.querySelector('.tools-search');
    const selectQuery = () => press(contents, 'A', {in: search, modifiers: ['control'], until: () => {
      const input = document.querySelector('.tools-search');
      return input === document.activeElement && input.selectionStart === 0 && input.selectionEnd === input.value.length;
    }});
    await selectQuery();
    await type(contents, 'plugin search', search, 'v1.js', shows('configured; load not verified'));
    await selectQuery();
    await press(contents, 'Backspace', {in: search,
      until: () => document.querySelector('.tools-search')?.value === '',
    });
    await select('State', 'configured');
    await openRow('v1.js', 'project', shows('Disable unavailable'));
    await capture('opencode-configured');

    await enterSource('Update', 'Replacement source', sources[1]);
    await clickButton(contents, 'Preview', undefined, shows('v2.js'));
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
    await clickButton(contents, 'Remove', undefined, shows('Preview · OpenCode'));
    const before = await readFile(config[0], 'utf8');
    const externalChange = before.replace('"autoupdate": false', '"autoupdate": true');
    assert.notEqual(externalChange, before);
    await writeFile(config[0], externalChange);
    await clickButton(contents, 'Confirm', undefined, shows('Plugin action failed'));
    assert.equal(await readFile(config[0], 'utf8'), externalChange);
    await dismissOutcome();
    await openRow('v2.js', 'project');
    await clickButton(contents, 'Remove', undefined, shows('Preview · OpenCode'));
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
    await openRow('@example/orchard', 'user', shows('version 1.2.3'));
    await clickButton(contents, 'Remove', undefined, shows('Preview · OpenCode'));
    await applied();
    assert.equal(await readFile(config[0], 'utf8'), after);
    assert.equal(await readFile(config[1], 'utf8'), original);
    console.log(`Plugins measurements: UI install through refreshed listing ${installMs} ms; two-project native probe wall times ${JSON.stringify(probeTimes)}`);
  } finally {
    dialog.showMessageBox = originalDialog;
  }
}
