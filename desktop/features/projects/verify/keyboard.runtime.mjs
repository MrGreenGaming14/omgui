import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {waitFor, clickButton, clickTab, evaluate, expectPage, press, type, chooseByKeyboard, chooseFromPicker} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {selectOrchard, prepareOrchard} from './orchard.mjs';
import {protocolLog} from '../../../../tooling/driver/fixtures/codex.mjs';
import {interceptMessageBoxes} from '../../../../tooling/driver/message-boxes.mjs';

async function exerciseProjectToolKeys(window, consent) {
  const contents = window.webContents;
  const project = join(process.env.OMGUI_SMOKE_ROOT, 'orchard');
  const filename = 'keyboard.txt';
  const fixture = 'This project file was opened from the keyboard.\n';
  await writeFile(join(project, filename), fixture);
  assert.match(await evaluate(contents, ({nav}) => nav?.innerText ?? ''), /Orchard/,
    'The selected session must retain its registered project before opening Files');
  const openTile = async (title, tile) => {
    await clickTab(contents, 'chat');
    await press(contents, 'K', {in: () => document.activeElement, modifiers: ['control'],
      until: ({commandPalette}) => document.activeElement === commandPalette?.querySelector('input')});
    await chooseFromPicker(contents, 'commandPalette', `open ${title} tile`, `Open ${title} tile`, {
      until: ({tabFor}, tile) => document.activeElement === tabFor(tile) && tabFor(tile)?.getAttribute('aria-selected') === 'true',
      untilArgs: [tile],
    });
  };
  await openTile('Files', 'files');
  await chooseByKeyboard(contents, filename, null, {until: ({visible}, fixture) => {
    const preview = document.querySelector('[aria-label="File preview"] pre');
    return visible(preview) && preview.textContent === fixture;
  }, untilArgs: [fixture]});
  await clickButton(contents, 'Close Files', {pane: 'chat'});

  await openTile('Terminal', 'terminal');
  const promptIndex = consent.arm();
  await chooseByKeyboard(contents, 'Start terminal', null);
  const prompt = await waitFor(() => consent.prompts[promptIndex], () => 'Enter on Start terminal did not request consent');
  assert.equal(prompt.options.title, 'Start a local shell?');
  prompt.respond(1);
  await expectPage(contents, 'a running terminal with an editable Command field', ({ready}) =>
    ready(document.querySelector('[aria-label^="Terminal for "] textarea')));
  await contents.executeJavaScript('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
  const focused = await evaluate(contents, () => ({
    active: document.activeElement?.outerHTML ?? '',
    command: document.querySelector('[aria-label^="Terminal for "] textarea')?.outerHTML ?? '',
  }));
  assert.equal(focused.active, focused.command, `Starting the shell with Enter must focus Command: ${JSON.stringify(focused)}`);
  const command = () => document.querySelector('[aria-label^="Terminal for "] textarea');
  await type(contents, 'terminal Command', command, 'pwd', {until: () => document.activeElement.value === 'pwd'});
  await press(contents, 'Enter', {in: command, until: ({visible}, project) => {
    const output = document.querySelector('[aria-label="Terminal output"]');
    return visible(output) && output.textContent.split('\n').includes(project);
  }, untilArgs: [project]});
  await clickButton(contents, 'Close Terminal', {pane: 'chat'});
}

export async function verify({fixture, journal, open, env, root}) {
  await fixture();
  await journal();
  await prepareOrchard(env, root);
  await writeFile(protocolLog(root), '');
  await open();
  assert.deepEqual(await protocolFrames(root), [], 'Using project tools must not launch or contact a harness');
}

export async function run({window, electron: {dialog}}) {
  const consent = interceptMessageBoxes(dialog);
  try {
    await selectOrchard(window);
    return await exerciseProjectToolKeys(window, consent);
  } finally { consent.restore(); }
}
