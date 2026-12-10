import assert from 'node:assert/strict';
import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';

// Runs inside the isolated smoke profile with a live draft in a detached Composer.
export async function exerciseTheme(window, detached, data, draft, {clickButton, expectPage, mouseClick, pressKey, screenshot}) {
  const main = window.webContents, child = detached.webContents;
  const folder = join(data, 'themes');
  const parent = join(folder, 'smoke-parent.toml');
  const draw = (side, composer) => `name = "Smoke parent"\nbase = "dark"\n[style.container.side.base]\nbg = "${side}"\n[style.container.composer.base]\nbg = "${composer}"\n`;
  await mkdir(folder, {recursive: true});
  await writeFile(parent, draw('#16324a', '#23374d'));
  await writeFile(join(folder, 'smoke-child.toml'), 'name = "Smoke child"\nextends = "smoke-parent"\n');
  async function select(name) {
    window.focus(); main.focus();
    await clickButton(main, 'Settings', 'nav');
    await clickButton(main, 'Appearance');
    const picker = await expectPage(main, 'theme selector', ({point}) => point([...document.querySelectorAll('dialog[open] label')].find(l => l.textContent.trim() === 'Theme')?.control));
    mouseClick(main, picker);
    mouseClick(main, await expectPage(main, name, ({point}, label) => point([...document.querySelectorAll('[role="option"]')].find(o => o.textContent.trim() === label)), name));
    await expectPage(main, 'saved theme choice', ({visible}, label) => [...document.querySelectorAll('dialog[open] [role="combobox"]')].some(c => visible(c) && c.innerText.includes(label)), name);
    if (name === 'Smoke child') {
      await main.executeJavaScript('Promise.all(document.getAnimations().filter(a => Number.isFinite(a.effect?.getComputedTiming().endTime)).map(a => a.finished.catch(() => {}))).then(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))))');
      await screenshot(main, 'appearance');
    }
    pressKey(main, 'Escape');
    await expectPage(main, 'dismissed appearance settings', () => !document.querySelector('dialog[open][aria-label="Settings"]'));
  }
  async function colors(side, composer) {
    await expectPage(main, `sidebar ${side}`, (_p, color) => [...document.querySelectorAll('.session-sidebar, .tile-bar')].some(e => getComputedStyle(e).backgroundColor === color), side);
    await expectPage(child, `detached composer ${composer} with its draft`, ({composer: input}, color, text) => input?.value === text && [...document.querySelectorAll('.astryx-chat-composer > :has(.composer-keyword-field, .astryx-chat-composer-input, textarea):not(.astryx-chat-composer-drawer)')].some(e => getComputedStyle(e).backgroundColor === color), composer, draft);
  }
  const mainPid = main.getOSProcessId(), childPid = child.getOSProcessId();
  await select('Smoke child');
  await colors('rgb(22, 50, 74)', 'rgb(35, 55, 77)');
  await screenshot(main, 'theme-before');
  await writeFile(parent, draw('#3b2052', '#4c265e'));
  await colors('rgb(59, 32, 82)', 'rgb(76, 38, 94)');
  await screenshot(main, 'theme-after');
  await screenshot(child, 'theme-detached');
  assert.equal(main.getOSProcessId(), mainPid);
  assert.equal(child.getOSProcessId(), childPid);
  console.log('Theme smoke: edited a parent TOML; main sidebar and detached composer repainted with the draft intact');
}
