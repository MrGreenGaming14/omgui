import assert from 'node:assert/strict';
import {access, mkdir, readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';

// Use real local programs. The receipt exposes accidental execution during
// preview, duplicate approval and an incorrect edge after editing the copy.
export async function exerciseJam(window, {
  clickButton, clickTab, expectPage, focusButtonByKeyboard, mouseClick, pressKey, screenshot,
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
  const click = title => clickButton(contents, title);
  const pointAt = async (selector, title) => mouseClick(contents, await expectPage(contents, title,
    ({point, visible}, selector) => point([...document.querySelectorAll(selector)].find(visible)), selector));
  async function open(name, source) {
    await click('Saved jams');
    mouseClick(contents, await expectPage(contents, 'project graph chooser', ({point, visible}) =>
      point([...document.querySelectorAll('label')].find(el => visible(el) && el.textContent.trim() === 'Project graph')?.control)));
    mouseClick(contents, await expectPage(contents, `saved graph ${name}`, ({point, visible}, name) =>
      point([...document.querySelectorAll('[role="option"]')].find(el => visible(el) && el.innerText.trim() === name)), name));
    await click('Open');
    await expectPage(contents, `read-only ${name} preview`, (_, source) =>
      [...document.querySelectorAll('textarea')].some(el => el.readOnly && el.value === source), source);
  }
  async function run() {
    await click('Run');
    await click('Start run');
    await expectPage(contents, 'a held program', ({button, ready}) => ready(button('Approve and run')));
    await assert.rejects(access(marker), {code: 'ENOENT'});
  }
  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Jam Graph', 'menu');
  await open('route', original);
  await click('Edit TOML');
  await pointAt('textarea:not([readonly])', 'editable graph source');
  await expectPage(contents, 'focused TOML editor', () => document.activeElement.matches('textarea:not([readonly])'));
  pressKey(contents, 'A', ['control']);
  await expectPage(contents, 'selected original source', () => {
    const field = document.activeElement;
    return field.selectionStart === 0 && field.selectionEnd === field.value.length;
  });
  await contents.insertText(edited);
  await expectPage(contents, 'edited edge', (_, edited) => document.activeElement.value === edited, edited);
  pressKey(contents, 'Tab');
  await expectPage(contents, 'keyboard focus in Copy name', () =>
    document.activeElement.matches('input') && [...document.activeElement.labels].some(label => label.textContent.trim() === 'Copy name'));
  await contents.insertText('fallback');
  await click('Save copy');
  await expectPage(contents, 'saved copy confirmation', () => document.body.innerText.includes('Saved “fallback”'));
  await screenshot(contents, 'jam-copy');
  await click('Close');
  await open('route', original);
  assert.equal(await readFile(join(dir, 'route.toml'), 'utf8'), original);
  await run();
  await clickTab(contents, 'chat');
  await expectPage(contents, 'exact command and working directory in Chat', ({transcript, button}, cwd) =>
    button('Deny', transcript) && transcript.innerText.includes(cwd) && transcript.innerText.includes('echo once >> receipt'), cwd);
  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Decisions', 'menu');
  await expectPage(contents, 'the correct program in Decisions', ({button}, cwd) => {
    const pane = document.querySelector('.standalone-decisions');
    return button('Deny', pane) && pane.innerText.includes('check_route') && pane.innerText.includes(cwd) &&
      !pane.innerText.includes('No pending decisions');
  }, cwd);
  await click('Deny');
  await expectPage(contents, 'the denial', () => document.body.innerText.includes('Denied by the user'));
  await assert.rejects(access(marker), {code: 'ENOENT'});
  await clickTab(contents, 'jam.graph');
  await open('fallback', edited);
  await run();
  await clickTab(contents, 'decisions');
  await focusButtonByKeyboard(contents, 'Approve and run');
  await screenshot(contents, 'jam-review');
  pressKey(contents, 'Enter');
  await expectPage(contents, 'exit, mapped outcome and output', () => {
    const text = document.querySelector('.standalone-decisions')?.innerText;
    return text?.includes('pass · Exit 0') && text.includes('reviewed') && !text.includes('Approve and run');
  });
  assert.equal(await readFile(marker, 'utf8'), 'once\n');
  await screenshot(contents, 'jam-result');
}
