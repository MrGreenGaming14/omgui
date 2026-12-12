import assert from 'node:assert/strict';
import {mkdir, readFile, rename, writeFile} from 'node:fs/promises';
import {join} from 'node:path';

async function openAppearance(window, clickButton) {
  window.focus();
  window.webContents.focus();
  await clickButton(window.webContents, 'Settings', 'nav');
  await clickButton(window.webContents, 'Appearance');
}

async function selectTheme(contents, name, {expectPage, mouseClick}) {
  const picker = await expectPage(contents, 'theme selector', ({point}) =>
    point([...document.querySelectorAll('dialog[open] label')].find(l => l.textContent.trim() === 'Theme')?.control));
  mouseClick(contents, picker);
  mouseClick(contents, await expectPage(contents, name, ({point}, label) =>
    point([...document.querySelectorAll('[role="option"]')].find(o => o.textContent.trim() === label)), name));
  await expectTheme(contents, name, expectPage);
}

function expectTheme(contents, name, expectPage) {
  return expectPage(contents, `${name} theme choice`, ({visible}, label) =>
    [...document.querySelectorAll('dialog[open] [role="combobox"]')].some(c => visible(c) && c.innerText.trim() === label), name);
}

function settledPaint(contents) {
  return contents.executeJavaScript('Promise.all(document.getAnimations().filter(a => Number.isFinite(a.effect?.getComputedTiming().endTime)).map(a => a.finished.catch(() => {}))).then(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))))');
}

const configFor = slug => `version = 1\nprofile = "${slug}"\n`;
const manifestFor = (data, slug) => join(data, 'profiles', slug, 'profile.toml');

export async function seedProfileContrast(data) {
  for (const [slug, name] of [['design', 'Design workspace'], ['research', 'Research workspace']]) {
    await mkdir(join(data, 'profiles', slug), {recursive: true});
    await writeFile(manifestFor(data, slug), `name = "${name}"\n[theme]\nname = "dark"\n`);
  }
  await writeFile(join(data, 'config.toml'), configFor('design'));
}

async function replace(path, text) {
  await writeFile(`${path}.new`, text);
  await rename(`${path}.new`, path);
}

function luminance(rgb) {
  const linear = channel => channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  return 0.2126 * linear((rgb >> 16 & 255) / 255)
    + 0.7152 * linear((rgb >> 8 & 255) / 255)
    + 0.0722 * linear((rgb & 255) / 255);
}

function contrast(first, second) {
  return (Math.max(first, second) + 0.05) / (Math.min(first, second) + 0.05);
}

async function measureProfile(contents, {rect, color}, theme) {
  const parsed = /^rgb\((\d+), (\d+), (\d+)\)$/.exec(color);
  assert.ok(parsed, `${theme}: expected opaque profile text, got ${color}`);
  const foreground = Number(parsed[1]) << 16 | Number(parsed[2]) << 8 | Number(parsed[3]);
  // Only the text run is captured: the dominant pixel is the dialog surface
  // behind the text, including any compositing by Chromium.
  const bitmap = (await contents.capturePage(rect)).toBitmap();
  const counts = new Map();
  for (let i = 0; i < bitmap.length; i += 4) {
    const rgb = bitmap.readUInt32LE(i) & 0xffffff; // NativeImage's bitmap is BGRA on Linux.
    counts.set(rgb, (counts.get(rgb) ?? 0) + 1);
  }
  const [background, count] = [...counts].reduce((max, pair) => pair[1] > max[1] ? pair : max, [0, 0]);
  assert.ok(count > bitmap.length / 8, `${theme}: expected one rendered background behind the profile text`);
  const base = luminance(background);
  const ratio = contrast(luminance(foreground), base);
  const rendered = [...counts.keys()].reduce((max, pixel) => Math.max(max, contrast(luminance(pixel), base)), 1);
  const hex = rgb => `#${rgb.toString(16).padStart(6, '0')}`;
  const description = `${theme}: ${hex(foreground)} on ${hex(background)}; WCAG ${ratio.toFixed(2)}:1, strongest rendered pixel ${rendered.toFixed(2)}:1`;
  console.log(description);
  assert.ok(ratio >= 4.5 && rendered >= 4.5, description);
  return background;
}

export async function exerciseProfileContrast(window, data, ui) {
  const contents = window.webContents;
  const {clickButton, expectPage, screenshot} = ui;
  const profile = name => expectPage(contents, `active workspace profile ${name}`, ({visible}, name) => {
    const label = [...document.querySelectorAll('dialog[open][aria-label="Settings"] p[role="status"]')]
      .find(element => visible(element) && element.innerText === `Active profile: ${name}`);
    if (!label) return null;
    const range = document.createRange();
    range.selectNodeContents(label);
    const {left, top, right, bottom} = range.getBoundingClientRect();
    const x = Math.floor(left), y = Math.floor(top);
    return {color: getComputedStyle(label).color, rect: {x, y, width: Math.ceil(right) - x, height: Math.ceil(bottom) - y}};
  }, name);
  await openAppearance(window, clickButton);
  const backgrounds = [];
  for (const theme of ['Light', 'Dark']) {
    await selectTheme(contents, theme, ui);
    await settledPaint(contents);
    backgrounds.push(await measureProfile(contents, await profile('Design workspace'), theme));
    await screenshot(contents, theme.toLowerCase());
  }
  assert.notEqual(...backgrounds, 'Light and Dark must paint different surfaces');

  await replace(manifestFor(data, 'design'), 'name = "Design studio"\n[theme]\nname = "dark"\n');
  await profile('Design studio');
  await replace(join(data, 'config.toml'), configFor('research'));
  await profile('Research workspace');
  await expectTheme(contents, 'Dark', expectPage);
  console.log('Active workspace profile smoke passed: both stock themes meet WCAG AA; profile rename and switch update without changing the theme');
}

export async function exerciseAurora(window, ui) {
  const main = window.webContents;
  await openAppearance(window, ui.clickButton);
  await selectTheme(main, 'Aurora Glass', ui);
  await settledPaint(main);
  await ui.expectPage(main, 'frosted settings over a shared gradient', () =>
    getComputedStyle(document.querySelector('dialog[open].preferences-dialog')).backdropFilter.includes('blur') &&
    getComputedStyle(document.querySelector('.workspace')).backgroundImage.includes('radial-gradient'));
  await ui.screenshot(main, 'aurora-settings');
  ui.pressKey(main, 'Escape');
  await ui.expectPage(main, 'frosted panes with a clear transcript', () =>
    !document.querySelector('dialog[open]') &&
    [...document.querySelectorAll('.tile-pane')].every(pane =>
      getComputedStyle(pane, pane.dataset.activeTile === 'chat' ? '::before' : null).backdropFilter.includes('blur')) &&
    getComputedStyle(document.querySelector('.astryx-chat-message-list')).backdropFilter === 'none');
  await settledPaint(main);
  await ui.screenshot(main, 'aurora');

  const wheel = await ui.expectPage(main, 'scrollable chat with session todos', ({main}) => {
    const layout = main.querySelector('.chat-layout');
    if (!layout.querySelector('.session-todos[open]') || layout.scrollHeight <= layout.clientHeight) return null;
    const {left, top, width} = layout.getBoundingClientRect();
    return {x: Math.round(left + width / 2), y: Math.round(top + 40)};
  });
  main.sendInputEvent({type: 'mouseWheel', ...wheel, deltaX: 0, deltaY: 480});
  for (const open of [true, false]) {
    // Sample the empty gap between labels and controls, not the foreground.
    // A computed blur alone doesn't prove Chromium actually frosted the text.
    const {rect, toggle} = await ui.expectPage(main, 'text behind the glass dock', ({main, transcript, point}, open) => {
      const todos = main.querySelector('.session-todos');
      if (todos.open !== open) return null;
      const band = (open ? todos : main.querySelector('.composer-toolbar')).getBoundingClientRect();
      const reply = [...transcript.querySelectorAll('[data-transcript-message]')].at(-1).getBoundingClientRect();
      if (reply.top > band.top || reply.bottom < band.bottom) return null;
      const rect = {x: Math.round(band.left + band.width / 2) - 40, y: Math.ceil(band.top),
        width: 80, height: Math.floor(band.height)};
      return {rect, toggle: point(todos.querySelector('summary'))};
    }, open);
    await settledPaint(main);
    await ui.screenshot(main, open ? 'aurora-todos' : 'aurora-toolbar');
    const pixels = (await main.capturePage(rect)).toBitmap();
    let low = 1, high = 0;
    for (let i = 0; i < pixels.length; i += 4) {
      const light = luminance(pixels.readUInt32LE(i));
      low = Math.min(low, light);
      high = Math.max(high, light);
    }
    assert.ok(pixels.length && contrast(low, high) < 2, `Sharp transcript behind ${open ? 'todos' : 'toolbar'}`);
    if (open) ui.mouseClick(main, toggle);
  }
}

export async function exerciseThemeFallback(window, data, draft, ui) {
  const main = window.webContents;
  const baseline = process.env.OMGUI_SETTINGS_BASELINE === '1';
  const folder = join(data, 'themes');
  const parent = join(folder, 'copper.toml');
  const movedParent = join(data, 'copper.toml');
  const manifest = manifestFor(data, 'default');
  const copper = 'name = "Copper"\nbase = "dark"\n[style.container.side.base]\nbg = "#202c38"\n';
  const inherited = 'rgb(32, 44, 56)';
  const missing = 'theme `apricot` skipped: extends `copper` not found';
  const malformed = `theme file \`${parent}\` has invalid TOML:`;
  await mkdir(folder, {recursive: true});
  await writeFile(parent, copper);
  await writeFile(join(folder, 'apricot.toml'), 'name = "Apricot"\nextends = "copper"\n');
  await openAppearance(window, ui.clickButton);
  const pid = main.getOSProcessId();
  const sidebarColor = (_page, expected) => {
    const sidebar = document.querySelector('.session-sidebar');
    const color = sidebar && getComputedStyle(sidebar).backgroundColor;
    return color && (!expected || color === expected) && color;
  };
  await expectTheme(main, 'System', ui.expectPage);
  const system = await ui.expectPage(main, 'painted System sidebar', sidebarColor);
  assert.notEqual(system, inherited);

  const saved = 'Theme saved.';
  const themeSaved = ({settings}, text) => [...settings.querySelectorAll('p[role="status"]')]
    .some(status => status.textContent.trim() === text);
  const capture = async (variant, text) => {
    if (!process.env.OMGUI_SCREENSHOT) return;
    await ui.expectPage(main, `visible screenshot target ${text}`, ({point, settings}, label) => {
      const marker = [...settings.querySelectorAll('p[role="status"], h3, [role="combobox"]')]
        .find(element => element.textContent.trim() === label);
      const target = label === 'Theme notices' ? marker?.closest('[role="status"]') : marker;
      if (!point(target)) return false;
      const {left, right, top, bottom} = target.getBoundingClientRect();
      const x = (left + right) / 2;
      return [top + 1, bottom - 1].every(y => target.contains(document.elementFromPoint(x, y)));
    }, text);
    await settledPaint(main);
    await ui.screenshot(main, `theme-fallback-${variant}`);
  };
  const saveTheme = async (name, id, color) => {
    await selectTheme(main, name, ui);
    if (color) await ui.expectPage(main, `${name}’s inherited sidebar`, sidebarColor, color);
    await ui.expectPage(main, `${name} save confirmation`, themeSaved, saved);
    const preference = await readFile(manifest, 'utf8');
    assert.match(preference, new RegExp(`^theme\\s*=\\s*"${id}"$`, 'm'));
    return preference;
  };
  const inspect = async (phase, name, color) => {
    await expectTheme(main, name, ui.expectPage);
    await ui.expectPage(main, `${name} sidebar color`, sidebarColor, color);
    await settledPaint(main);
    assert.equal(main.getOSProcessId(), pid);
    // Baseline evidence must come from the original renderer, not a recreated notice.
    assert.equal(await ui.evaluate(main, themeSaved, saved), baseline, baseline
      ? `${phase}: expected the base renderer’s stale save confirmation`
      : `${phase}: stale save confirmation`);
    return ui.evaluate(main, ({settings}) =>
      [...settings.querySelectorAll('h3')].find(heading => heading.textContent.trim() === 'Theme notices')
        ?.closest('[role="status"]')?.innerText ?? '');
  };

  let preference = await saveTheme('Apricot', 'apricot', inherited);
  await capture('initial-save', saved);
  for (const broken of ['missing', 'malformed']) {
    if (broken === 'missing') await rename(parent, movedParent);
    else await replace(parent, 'name = "Copper"\nbase = "dark"\n[style.container.side.base\n');

    const fallback = await inspect(`${broken} parent`, 'System', system);
    assert.ok(fallback.includes(missing), `${broken} parent: Theme notices must identify Apricot and Copper`);
    if (broken === 'malformed') {
      assert.ok(fallback.includes(malformed), 'Theme notices must identify the file with invalid TOML');
    }
    assert.equal(await readFile(manifest, 'utf8'), preference, 'fallback must not rewrite the saved theme');
    await capture(`${broken}-notice`, 'Theme notices');
    if (baseline) await capture(`${broken}-stale-success`, saved);

    if (broken === 'missing') await rename(movedParent, parent);
    else await replace(parent, copper);
    const restored = await inspect(`restored ${broken} parent`, 'Apricot', inherited);
    assert.ok(!restored.includes(missing) && !restored.includes(malformed), 'repair must clear obsolete notices');
    assert.equal(await readFile(manifest, 'utf8'), preference);
    if (broken === 'malformed') await capture('restored', 'Apricot');

    await saveTheme('Dark', 'dark');
    preference = await saveTheme('Apricot', 'apricot', inherited);
  }
  await capture('reselected', saved);
  ui.pressKey(main, 'Escape');
  await ui.expectPage(main, 'original unsent draft after both recoveries and reselection',
    ({composer, settings}, text) => !settings && composer?.value === text, draft);
  console.log(`Theme fallback smoke: sidebar ${inherited} → ${system} → ${inherited} for both failures; ${baseline ? 'base stale success observed' : 'no stale success'}; notices, unchanged preference, retained draft and new saves confirmed`);
}

// Runs inside the isolated smoke profile with a live draft in a detached Composer.
export async function exerciseTheme(window, detached, data, draft, {clickButton, expectPage, mouseClick, pressKey, screenshot}) {
  const main = window.webContents, child = detached.webContents;
  if (process.argv.includes('--themes-only')) {
    await expectPage(child, 'glass and draft carried to the detached composer', ({composer}, draft) =>
      composer?.value === draft && getComputedStyle(document.querySelector('.detached-tile-body')).backdropFilter.includes('blur'), draft);
    await settledPaint(child);
    await screenshot(child, 'aurora-detached');
  }
  const folder = join(data, 'themes');
  const parent = join(folder, 'smoke-parent.toml');
  const draw = (side, composer) => `name = "Smoke parent"\nbase = "dark"\n[style.container.side.base]\nbg = "${side}"\n[style.container.composer.base]\nbg = "${composer}"\n`;
  await mkdir(folder, {recursive: true});
  await writeFile(parent, draw('#16324a', '#23374d'));
  await writeFile(join(folder, 'smoke-child.toml'), 'name = "Smoke child"\nextends = "smoke-parent"\n');
  async function select(name) {
    await openAppearance(window, clickButton);
    await selectTheme(main, name, {expectPage, mouseClick});
    if (name === 'Smoke child') {
      await settledPaint(main);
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
  for (const contents of [main, child]) {
    assert.equal(await contents.executeJavaScript(`getComputedStyle(document.querySelector('.tile-pane, .detached-tile-body')).backdropFilter`), 'none');
  }
  await screenshot(main, 'theme-before');
  await writeFile(parent, draw('#3b2052', '#4c265e'));
  await colors('rgb(59, 32, 82)', 'rgb(76, 38, 94)');
  await screenshot(main, 'theme-after');
  // Settings brought the main window to the front. Give the occluded child
  // a compositor frame before asking Chromium to capture its surface.
  detached.focus();
  await settledPaint(child);
  await screenshot(child, 'theme-detached');
  assert.equal(main.getOSProcessId(), mainPid);
  assert.equal(child.getOSProcessId(), childPid);
  console.log('Theme smoke: edited a parent TOML; main sidebar and detached composer repainted with the draft intact');
}
