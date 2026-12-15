import assert from 'node:assert/strict';
import {copyFile, mkdir, mkdtemp, readFile, rename, rm, symlink, utimes, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {deflateSync} from 'node:zlib';

const {themeRead, themeEdit, saveUserTile} = createRequire(import.meta.url)('../../../native/omgui_app.node');

async function workspace(t) {
  const dir = await mkdtemp(join(tmpdir(), 'omgui-theme-'));
  t.after(() => rm(dir, {recursive: true, force: true}));
  return dir;
}

const read = async (dir, dark = true, revision) => JSON.parse(await themeRead(dir, dark, revision));
const edit = (dir, action) => themeEdit(dir, JSON.stringify(action));

function pixel(red) {
  const chunk = (kind, data) => {
    const bytes = Buffer.concat([Buffer.from(kind), data]);
    let crc = 0xffffffff;
    for (const byte of bytes) {
      crc ^= byte;
      for (let bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ (crc & 1 ? 0xedb88320 : 0);
    }
    const output = Buffer.alloc(8 + bytes.length);
    output.writeUInt32BE(data.length);
    bytes.copy(output, 4);
    output.writeUInt32BE((crc ^ 0xffffffff) >>> 0, output.length - 4);
    return output;
  };
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    chunk('IHDR', Buffer.from([0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0])),
    chunk('IDAT', deflateSync(Buffer.from([0, red, 0, 0, 255]))), chunk('IEND', Buffer.alloc(0)),
  ]);
}

function face(snapshot, part, mask = 0) {
  const {states, faces} = snapshot.recipes[part];
  return faces[states[mask]];
}

test('themes resolve layers and preserve the active profile during native edits', async t => {
  const dir = await workspace(t);
  const themes = join(dir, 'themes');
  const profile = join(dir, 'profiles', 'work');
  await mkdir(themes);
  await mkdir(profile, {recursive: true});
  const config = join(dir, 'config.toml');
  await writeFile(config, 'version = 1\nprofile = "work"\ncolor_scheme = "dark"\n');
  await writeFile(join(themes, 'base.toml'), `base = "light"
name = "Base layer"
[color]
ok = "#2060a0"
accent = "ok"
[style.button.primary.hover]
fg = "accent"
`);
  await writeFile(join(themes, 'child.toml'), `extends = "base"
name = "Child layer"
[scale]
text = 1.5
[style.button.primary.base]
border = "#ff0000"
border_width = 3
`);
  const manifest = join(profile, 'profile.toml');
  await writeFile(manifest, 'name = "Work"\nunknown = "keep this"\n[theme]\nname = "child"\n[theme.color]\nok = "#00ff00"\n');
  let state = await read(dir);
  assert.equal(state.active, 'child');
  assert.equal(state.profileName, 'Work');
  assert.equal(state.variant, 'light');
  assert.equal(state.values['color.accent'], '#2060a0');
  assert.equal(state.sources['color.accent'], 'Base layer');
  assert.equal(state.values['color.ok'], '#00ff00');
  assert.equal(state.sources['color.ok'], 'Profile override');
  assert.equal(state.values['text.body'], '21');
  assert.equal(state.values['style.button.primary.hover.border_width'], '3');
  assert.equal(state.sources['style.button.primary.hover.border_width'], 'Child layer');
  assert.equal(state.schemaVersion, 1);
  assert.equal(face(state, 'button.primary', 2).border_width, '3');
  assert.deepEqual(state.choices.find(choice => choice.id === 'child'), {id: 'child', name: 'Child layer', extends: 'base'});
  assert.equal(await read(dir, true, state.revision), null);

  await Promise.all([
    edit(dir, {kind: 'override', key: 'color.accent', value: '#ff0028'}),
    saveUserTile(dir, JSON.stringify({
      id: 'status', title: 'Status', sessionRead: false,
      source: 'fn init(params, saved) { 0 }\nfn view(state, ctx) { ui.text("Status") }\nfn update(state, event, ctx) { state }',
    })),
  ]);
  assert.match(await readFile(manifest, 'utf8'), /unknown\s*=\s*"keep this"/);
  assert.match(await readFile(manifest, 'utf8'), /id\s*=\s*"status"/);
  state = await read(dir, true, state.revision);
  assert.equal(state.values['color.accent'], '#ff0028');
  await assert.rejects(edit(dir, {kind: 'override', key: 'window.opacity', value: '2'}), /\[0.3, 1.0\]/);
  await assert.rejects(edit(dir, {kind: 'override', key: 'style.button.primary.hover.bg', value: 'text@nan'}), /unknown recipe or value/);
  await edit(dir, {kind: 'override', key: 'color.accent', value: null});
  assert.equal((await read(dir)).values['color.accent'], '#2060a0');
  await edit(dir, {kind: 'override', key: 'scale.space', value: '1.2'});

  await edit(dir, {kind: 'save', id: 'copied', name: 'Copied', includeSizing: false, extend: false});
  state = await read(dir);
  assert.equal(state.active, 'copied');
  assert.equal(state.profileName, 'Work', 'saving a theme does not change the active profile');
  assert.equal(state.values['color.accent'], '#2060a0');
  assert.equal(state.values['text.body'], '21');
  assert.equal(state.overrides['color.ok'], undefined);
  assert.equal(state.overrides['scale.space'], '1.2', 'excluded sizes stay with the profile');
  await edit(dir, {kind: 'override', key: 'style.button.primary.base.shadow_x', value: '4'});
  await edit(dir, {kind: 'save', id: 'layer', name: 'Layer', includeSizing: true, extend: true});
  assert.match(await readFile(join(themes, 'layer.toml'), 'utf8'), /extends = "copied"/);
  const copied = join(themes, 'copied.toml');
  const copiedText = await readFile(copied, 'utf8');
  assert.match(copiedText, /border_width\s*=\s*3/);
  await writeFile(copied, copiedText.replace(/(border_width\s*=\s*)3/, (_, key) => `${key}4`));
  state = await read(dir);
  assert.equal(state.values['style.button.primary.hover.border_width'], '4', 'saved children still inherit live parent recipes');
  assert.equal(state.values['style.button.primary.hover.shadow_x'], '4', 'the child keeps its own independent field');
  assert.equal(state.overrides['scale.space'], undefined);
  await edit(dir, {kind: 'export', id: 'resolved', name: 'Resolved'});
  assert.equal((await read(dir)).active, 'layer');
  assert.match(await readFile(join(themes, 'resolved.toml'), 'utf8'), /base = "light"/);
  await assert.rejects(edit(dir, {kind: 'export', id: 'resolved', name: 'Another'}), /already exists/);
  await assert.rejects(edit(dir, {kind: 'delete', id: '../work'}), /Invalid user theme ID/);
  await edit(dir, {kind: 'delete', id: 'layer'});
  state = await read(dir, false);
  assert.equal(state.active, 'system');
  assert.equal(state.variant, 'dark');
  await writeFile(config, 'version = 1\nprofile = "work"\ncolor_scheme = "light"\n');
  assert.equal((await read(dir, false, state.revision)).variant, 'light');
  await edit(dir, {kind: 'select', id: 'system'});
  state = await read(dir, true);
  assert.equal(state.variant, 'dark', 'choosing System clears a legacy fixed preference');
  assert.equal((await read(dir, false, state.revision)).variant, 'light');
  assert.doesNotMatch(await readFile(config, 'utf8'), /color_scheme/);
});

test('Aurora Glass is an opt-in built-in that can be saved or exported', async t => {
  const dir = await workspace(t);
  const id = 'omgui-aurora-glass';
  const glass = 'window.glass';
  const gradient = 'window.ground.gradient.stops';
  const profile = join(dir, 'profiles', 'default', 'profile.toml');
  const initial = await read(dir, false);
  assert.equal(initial.active, 'system');
  assert.equal(initial.variant, 'light');
  assert.equal(initial.values[glass], 'false');
  assert.deepEqual(initial.choices.filter(choice => choice.id === id), [{id, name: 'Aurora Glass', extends: null}]);

  await edit(dir, {kind: 'select', id});
  const aurora = await read(dir, false, initial.revision);
  assert.equal(aurora.active, id);
  assert.equal(aurora.variant, 'dark', 'this built-in is dark regardless of the system preference');
  assert.equal(aurora.values[glass], 'true');
  assert.ok(JSON.parse(aurora.values[gradient]).length >= 2);
  assert.equal(aurora.sources[glass], 'Aurora Glass');
  assert.equal(aurora.sources[gradient], 'Aurora Glass');
  assert.deepEqual(aurora.notices, []);
  assert.match(await readFile(profile, 'utf8'), /^theme\s*=\s*"omgui-aurora-glass"$/m);
  await assert.rejects(edit(dir, {kind: 'delete', id}), /Invalid user theme ID/);

  await edit(dir, {kind: 'override', key: glass, value: 'false'});
  let state = await read(dir);
  assert.equal(state.values[glass], 'false');
  assert.equal(state.sources[glass], 'Profile override');
  assert.equal(state.values[gradient], aurora.values[gradient], 'the override does not replace the gradient');
  await edit(dir, {kind: 'override', key: glass, value: null});
  assert.equal((await read(dir)).values[glass], 'true');

  await edit(dir, {kind: 'export', id: 'glass-export', name: 'Glass export'});
  assert.equal((await read(dir)).active, id);
  await edit(dir, {kind: 'save', id: 'glass-copy', name: 'Glass copy', includeSizing: false, extend: true});
  for (const copy of ['glass-copy', 'glass-export']) {
    if (copy === 'glass-export') await edit(dir, {kind: 'select', id: copy});
    state = await read(dir, false);
    assert.equal(state.active, copy);
    assert.equal(state.variant, 'dark');
    assert.equal(state.values[glass], 'true');
    assert.equal(state.values[gradient], aurora.values[gradient]);
    assert.equal(state.choices.find(choice => choice.id === copy).extends, null);
    assert.deepEqual(state.notices, []);
  }

  await edit(dir, {kind: 'select', id: 'system'});
  state = await read(dir, false);
  assert.equal(state.active, initial.active);
  assert.deepEqual(state.values, initial.values);
  assert.deepEqual(state.notices, []);
});

test('v1 recipe faces compose simultaneous interactions before crossing the bridge', async t => {
  const dir = await workspace(t);
  await mkdir(join(dir, 'themes'));
  await writeFile(join(dir, 'themes', 'states.toml'), `base = "dark"
name = "Built-in (dark)"
[scale]
space = 1.5
[style.button.tab.hover]
border = "#112233"
[style.tile.tab.base]
padding = 6
[style.tile.tab.selected]
bg = "#334455"
[style.tile.tab.selected_hover]
fg = "#445566"
[style.tile.tab.pressed]
bg = "#556677"
padding = 12
[style.tile.tab.focused]
border = "#667788"
[style.tile.tab.disabled]
fg = "#778899"
[style.input.field.focused]
border = "#8899aa"
`);
  await edit(dir, {kind: 'select', id: 'states'});
  const snapshot = await read(dir);
  const tab = mask => face(snapshot, 'tile.tab', mask);
  const selected = 1, hover = 2, pressed = 4, focus = 8, disabled = 16;
  const over = tab(selected | hover);
  assert.equal(over.bg, '#334455');
  assert.equal(over.fg, '#445566');
  assert.equal(over.border, '#112233', 'the fallback tab supplies the missing hover border');
  const active = tab(selected | hover | pressed | focus);
  assert.equal(active.bg, '#556677');
  assert.equal(active.fg, '#445566');
  assert.equal(active.border, '#667788');
  assert.equal(active.padding_x, '9', 'interaction does not resize the tab');
  assert.equal(tab(disabled | selected).bg, '#334455');
  assert.equal(tab(disabled | selected).fg, '#778899');
  assert.equal(tab(disabled | selected).border, undefined);
  for (const bare of ['input.bare', 'editor.bare']) {
    assert.equal(face(snapshot, bare).bg, '#00000000');
    assert.equal(face(snapshot, bare).border_width, '0');
    assert.equal(face(snapshot, bare, focus | hover).border, '#8899aa', 'authorship is independent of the theme display name');
  }
});

test('active profile status tracks the selected workspace, not fallback theme preferences', async t => {
  const dir = await workspace(t);
  const config = join(dir, 'config.toml');
  const initial = await read(dir);
  assert.equal(initial.profileName, 'Default');
  await writeFile(config, 'version = 1\nprofile = "research"\n');
  const missing = await read(dir, true, initial.revision);
  assert.equal(missing.profileName, null, 'a missing profile is not Default');
  const profile = join(dir, 'profiles', 'research');
  await mkdir(profile, {recursive: true});
  await writeFile(join(profile, 'profile.toml'), 'name = "Research & Notes"\n');
  const restored = await read(dir, true, missing.revision);
  assert.equal(restored.profileName, 'Research & Notes');
  await writeFile(config, 'version = 1\nprofile = []\n');
  assert.equal((await read(dir, true, restored.revision)).profileName, null, 'invalid config cannot identify the active profile');
});

test('folder assets are bounded and inert; changes in parent assets reload the child', async t => {
  const dir = await workspace(t);
  const theme = join(dir, 'themes', 'folder');
  for (const kind of ['images', 'icons', 'fonts']) await mkdir(join(theme, kind), {recursive: true});
  await writeFile(join(theme, 'theme.toml'), `base = "dark"
[font]
ui = "Figtree"
[window.ground]
image = "images/ground.png"
min_contrast = 0
[icon]
set = "custom"
`);
  await writeFile(join(dir, 'themes', 'derived.toml'), 'extends = "folder"\n');
  const ground = join(theme, 'images', 'ground.png');
  await writeFile(ground, pixel(30));
  await copyFile(new URL('./fixtures/Figtree-Regular.ttf', import.meta.url), join(theme, 'fonts', 'sample.TTF'));
  const svg = (path = 'M2 2L20 20') => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path stroke="black" stroke-width="2" d="${path}"/></svg>`;
  const icon = join(theme, 'icons', 'check.svg');
  await writeFile(icon, svg());
  await writeFile(join(theme, 'icons', 'x.svg'), '<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><image href="https://invalid.example/track.png"/></svg>');
  await writeFile(join(theme, 'icons', 'unknown.svg'), svg());
  await writeFile(join(theme, 'fonts', 'invalid.ttf'), 'not a font');
  if (process.platform !== 'win32') {
    const outside = join(dir, 'outside.svg');
    await writeFile(outside, svg());
    await symlink(outside, join(theme, 'icons', 'plus.svg'));
  }
  await edit(dir, {kind: 'select', id: 'derived'});
  let state = await read(dir);
  assert.equal(state.values['window.ground.image'], 'images/ground.png');
  assert.equal(face(state, 'container.ground').bg, '#00000000');
  assert.equal(state.recipes['container.ground'].solidBg, state.values['color.ground']);
  assert.equal(state.assets.find(a => a.kind === 'image').url, `data:image/png;base64,${pixel(30).toString('base64')}`);
  assert.ok(state.assets.some(a => a.kind === 'font' && a.name === 'Figtree' && a.weight === '400' && a.url.startsWith('data:font/ttf;base64,')));
  assert.ok(state.assets.some(a => a.kind === 'icon' && a.name === 'check' && a.url.startsWith('data:image/png;base64,')));
  assert.ok(!state.assets.some(a => ['x', 'plus', 'unknown', 'invalid'].includes(a.name)));
  assert.ok(state.notices.some(n => n.startsWith('Theme:') && n.includes('Unknown custom icons')));
  assert.ok(state.notices.some(n => n.includes('simple SVG geometry')));
  assert.ok(state.notices.some(n => n.includes('invalid.ttf')));
  const time = new Date('2020-01-01T00:00:00Z');
  await utimes(icon, time, time);
  state = await read(dir);
  const before = state.assets.find(a => a.name === 'check').url;
  const replacement = join(theme, 'icons', 'replacement.tmp');
  await writeFile(replacement, svg('M2 20L20 2'));
  await utimes(replacement, time, time);
  await rename(replacement, icon);
  state = await read(dir, true, state.revision);
  assert.notEqual(state.assets.find(a => a.name === 'check').url, before);
  await edit(dir, {kind: 'plain', value: true});
  state = await read(dir);
  assert.equal(state.values['window.plain'], 'true');
  assert.equal(face(state, 'container.ground').bg, state.values['color.ground']);
  assert.ok(!state.assets.some(a => a.kind === 'image'));
  await edit(dir, {kind: 'plain', value: false});
  assert.equal((await read(dir)).values['window.plain'], 'false');
});
