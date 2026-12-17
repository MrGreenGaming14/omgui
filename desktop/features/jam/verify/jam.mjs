import assert from 'node:assert/strict';
import {access, mkdir, readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';

export async function exerciseJam(window, {
  click, clickButton, clickTab, focusButtonByKeyboard, press, screenshot, type,
}) {
  const contents = window.webContents;
  const cwd = join(process.env.OMGUI_SMOKE_ROOT, 'orchard');
  const dir = join(cwd, '.omp', 'jams');
  const marker = join(cwd, 'receipt');
  const original = `[[node]]
id = 'check_route'
run = ['/bin/sh', '-c', 'echo once >> receipt; echo reviewed']
outcomes = ['pass', 'fail']
[[node]]
id = 'receipt'
run = ['/usr/bin/printf', 'downstream']
outcomes = ['done']
[[edge]]
from = 'check_route'
on = 'pass'
to = 'receipt'
`;
  const edited = original.replace("on = 'pass'", "on = 'fail'");
  await mkdir(dir, {recursive: true});
  await writeFile(join(dir, 'route.toml'), original);
  const buttonClick = (title, options) => clickButton(contents, title, undefined, options);
  async function open(name, source) {
    await buttonClick('Saved jams');
    await click(contents, 'project graph chooser', ({visible}) =>
      [...document.querySelectorAll('label')].find(el => visible(el) && el.textContent.trim() === 'Project graph')?.control);
    await click(contents, `saved graph ${name}`, ({visible}, name) =>
      [...document.querySelectorAll('[role="option"]')].find(el => visible(el) && el.innerText.trim() === name), {args: [name]});
    await buttonClick('Open', {
      until: (_, source) =>
        [...document.querySelectorAll('textarea')].some(el => el.readOnly && el.value === source),
      untilArgs: [source],
    });
  }
  async function run() {
    await buttonClick('Run');
    await buttonClick('Start run', {
      until: ({button, ready}) => ready(button('Approve and run')),
    });
    await assert.rejects(access(marker), {code: 'ENOENT'});
  }
  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Jam Graph', 'menu');
  await open('route', original);
  await buttonClick('Edit TOML');
  const editor = ({visible}) => [...document.querySelectorAll('textarea:not([readonly])')].find(visible);
  await click(contents, 'editable graph source', editor, {
    until: () => document.activeElement.matches('textarea:not([readonly])'),
  });
  await press(contents, 'A', {in: editor, modifiers: ['control'], until: () => {
    const field = document.activeElement;
    return field.selectionStart === 0 && field.selectionEnd === field.value.length;
  }});
  await type(contents, 'graph source', editor, edited, {until: (_, edited) => document.activeElement.value === edited, untilArgs: [edited]});
  await press(contents, 'Tab', {in: editor, until: () => document.activeElement.matches('input') &&
    [...document.activeElement.labels].some(label => label.textContent.trim() === 'Copy name')});
  await type(contents, 'Copy name', () => [...document.querySelectorAll('label')]
    .find(label => label.textContent.trim() === 'Copy name')?.control, 'fallback');
  await buttonClick('Save copy', {
    until: () => document.body.innerText.includes('Saved “fallback”'),
  });
  await screenshot(contents, 'jam-copy');
  await buttonClick('Close');
  await open('route', original);
  assert.equal(await readFile(join(dir, 'route.toml'), 'utf8'), original);
  await run();
  await clickTab(contents, 'chat', {
    until: ({transcript, button}, cwd) =>
      button('Deny', transcript) && transcript.innerText.includes(cwd) && transcript.innerText.includes('echo once >> receipt'),
    untilArgs: [cwd],
  });
  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Decisions', 'menu', {
    until: ({button}, cwd) => {
      const pane = document.querySelector('.standalone-decisions');
      return button('Deny', pane) && pane.innerText.includes('check_route') && pane.innerText.includes(cwd) &&
        !pane.innerText.includes('No pending decisions');
    },
    untilArgs: [cwd],
  });
  await buttonClick('Deny', {
    until: () => document.body.innerText.includes('Denied by the user'),
  });
  await assert.rejects(access(marker), {code: 'ENOENT'});
  await clickTab(contents, 'jam.graph');
  await open('fallback', edited);
  await run();
  await clickTab(contents, 'decisions');
  await focusButtonByKeyboard(contents, 'Approve and run');
  await screenshot(contents, 'jam-review');
  await press(contents, 'Enter', {in: ({button}) => button('Approve and run'),
    until: () => {
      const text = document.querySelector('.standalone-decisions')?.innerText;
      return text?.includes('pass · Exit 0') && text.includes('reviewed') && !text.includes('Approve and run');
    },
  });
  assert.equal(await readFile(marker, 'utf8'), 'once\n');
  await screenshot(contents, 'jam-result');
}
