import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {mkdtemp, mkdir, readFile, realpath, rm, symlink, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {promisify} from 'node:util';

const native = createRequire(import.meta.url)('./omgui_app.node');

async function fixture(t) {
  const dir = await realpath(await mkdtemp(join(tmpdir(), 'omgui-preferences-')));
  t.after(() => rm(dir, {recursive: true, force: true}));
  return dir;
}

test('Rules lists ordered global and project instructions, and never scans unrelated files', async t => {
  const dir = await fixture(t);
  const home = join(dir, 'home');
  const project = join(dir, 'project');
  await mkdir(join(home, '.omp', 'agent', 'rules'), {recursive: true});
  await mkdir(join(project, '.omp', 'rules'), {recursive: true});
  for (const file of [
    join(home, '.omp', 'agent', 'RULES.md'), join(project, 'AGENTS.md'), join(project, 'CLAUDE.md'),
    join(project, '.omp', 'rules', 'review.md'), join(home, '.omp', 'agent', 'rules', 'style.md'),
    join(project, 'not-an-instruction.md'), join(project, '.omp', 'rules', 'notes.txt'),
  ]) await writeFile(file, '# Instructions');
  // Use a separate process so the behavior doesn't depend on the machine's ~/.omp or mutate this runner's environment.
  const addon = fileURLToPath(new URL('./omgui_app.node', import.meta.url));
  const {stdout} = await promisify(execFile)(process.execPath, ['-e', `
    const [addon, data, project] = process.argv.slice(1);
    require(addon).preferencesDocuments(data, project, 'rules').then(
      json => process.stdout.write(json),
      error => { console.error(error); process.exitCode = 1; }
    );
  `, addon, join(dir, 'data'), project], {env: {...process.env, HOME: home, USERPROFILE: home}});
  const found = JSON.parse(stdout).filter(row => row.exists).map(({key}) => `${key.scope}:${key.name}`);
  assert.deepEqual(found, ['global:RULES.md', 'project:AGENTS.md', 'project:CLAUDE.md', 'global:style.md', 'project:review.md']);
});

test('document edits update actual project rules, preserve line endings, and reject stale writes and deletes', async t => {
  const dir = await fixture(t);
  const config = join(dir, 'data');
  const project = join(dir, 'project');
  const key = {kind: 'rules', scope: 'project', name: 'review.md'};
  const file = join(project, '.omp', 'rules', key.name);
  await mkdir(project);
  const edit = async (revision, text) => JSON.parse(await native.preferencesEditRule(config, project, JSON.stringify({key, revision, text})));
  const read = async () => JSON.parse(await native.preferencesReadDocument(config, project, JSON.stringify(key)));
  const created = await edit(null, '# Review\r\n\r\nCheck work.\r\n');
  assert.equal(await readFile(file, 'utf8'), '# Review\r\n\r\nCheck work.\r\n');
  const changed = await edit(created.revision, '# Review\n\nCheck tests.\n');
  assert.equal(await readFile(file, 'utf8'), '# Review\r\n\r\nCheck tests.\r\n');
  await assert.rejects(edit(created.revision, null), /changed on disk/);
  await assert.rejects(edit(created.revision, 'Stale'), /changed on disk/);
  assert.deepEqual(await read(), changed);
  await edit(changed.revision, null);
  await assert.rejects(readFile(file), {code: 'ENOENT'});
  assert.deepEqual(await read(), {text: '', revision: null});
});

test('project documents never follow directory or leaf symlinks across the approved root', {skip: process.platform === 'win32'}, async t => {
  const dir = await fixture(t);
  const project = join(dir, 'project');
  const outside = join(dir, 'outside');
  const file = join(outside, 'AGENTS.md');
  await mkdir(project);
  await mkdir(outside);
  await writeFile(file, 'outside');
  await symlink(file, join(project, 'AGENTS.md'));
  const data = join(dir, 'data');
  const read = key => native.preferencesReadDocument(data, project, JSON.stringify({scope: 'project', ...key}));
  await assert.rejects(read({kind: 'instructions', name: 'AGENTS.md'}), /Unsafe preferences path/);
  await symlink(outside, join(project, '.omp'), 'dir');
  await assert.rejects(read({kind: 'rules', name: 'test.md'}), /Unsafe preferences path/);
  await assert.rejects(native.preferencesEditRule(data, project, JSON.stringify({
    key: {kind: 'rules', scope: 'project', name: 'test.md'}, revision: null, text: 'Do not write',
  })), /Unsafe preferences path/);
  await assert.rejects(read({kind: 'rules', name: '../../../outside/AGENTS.md'}), /Invalid configuration document name/);
  assert.equal(await readFile(file, 'utf8'), 'outside');
  await assert.rejects(readFile(join(outside, 'rules', 'test.md')), {code: 'ENOENT'});
});

test('editing app settings preserves unrelated and unknown TOML, including nested interop fields', async t => {
  const dir = await fixture(t);
  const file = join(dir, 'config.toml');
  await writeFile(file, [
    'version = 1', '# This comment belongs to the user.', 'chat_line_length = 65', 'future_top = "keep"',
    '[harness]', 'default = "omp"', 'future_harness = "keep"',
    '[interop]', 'enabled = false', 'future_interop = "keep"',
    '[interop.harness.codex]', 'app_rules = false', 'future_codex = "keep"', '',
  ].join('\n'));
  const edit = async (kind, value, other) => JSON.parse(await native.preferencesEditSetting(dir, JSON.stringify({kind, value, ...other})));
  assert.equal((await edit('chatLineLength', 480)).chatLineLength, 480);
  assert.equal((await edit('chatLineLength', null)).chatLineLength, null);
  assert.equal((await edit('interopEnabled', true)).interopEnabled, true);
  const changed = await edit('appRules', true, {harness: 'codex'});
  assert.equal(changed.harnesses.find(h => h.id === 'codex').appRules, true);
  assert.equal((await edit('defaultHarness', 'codex')).defaultHarness, 'codex');
  const onDisk = await readFile(file, 'utf8');
  for (const key of ['top', 'harness', 'interop', 'codex']) assert.match(onDisk, new RegExp(`future_${key} = "keep"`));
  assert.match(onDisk, /# This comment belongs to the user\./);
  assert.doesNotMatch(onDisk, /app_rules|chat_line_length/);
  await assert.rejects(edit('chatLineLength', 481), /between 20 and 480/);
  assert.equal(await readFile(file, 'utf8'), onDisk);
});

test('caller opt-ins persist independently without enabling injection or delegation targets', async t => {
  const dir = await fixture(t);
  const file = join(dir, 'config.toml');
  await writeFile(file, 'version = 1\n[interop.harness.codex]\ninject = false\nfuture = "keep"\n');
  const read = async () => JSON.parse(await native.preferencesSettings(dir)).harnesses;
  const edit = async change => native.preferencesEditSetting(dir, JSON.stringify(change));
  const opt = (harness, value) => edit({kind: 'interopCallerMode', harness, value});
  const modes = async () => {
    const rows = await read();
    return ['claude-code', 'codex'].map(id => rows.find(h => h.id === id).interopCallerMode);
  };
  assert.deepEqual(await modes(), [false, false]);
  await opt('claude-code', true);
  assert.deepEqual(await modes(), [true, false]);
  await opt('codex', true);
  assert.deepEqual(await modes(), [true, true]);
  await opt('claude-code', false);
  assert.deepEqual(await modes(), [false, true]);
  const rows = await read();
  assert.equal(rows.find(h => h.id === 'codex').interopInject, false);
  const before = await readFile(file, 'utf8');
  assert.match(before, /future = "keep"/);
  assert.match(before, /caller_access = "mode"/);
  for (const harness of ['claude-code', 'codex']) {
    const target = value => edit({kind: 'interopHarness', harness, injection: false, value});
    const row = rows.find(h => h.id === harness);
    if (process.platform !== 'linux') {
      assert.equal(row.interopTarget, null);
      await assert.rejects(target(true), /does not support delegated access/);
      continue;
    }
    assert.equal(row.interopTarget, false);
    await target(true);
    assert.deepEqual((await read()).find(h => h.id === harness), {...row, interopTarget: true});
    await target(false);
    assert.deepEqual((await read()).find(h => h.id === harness), row);
  }
  const beforeInvalid = await readFile(file, 'utf8');
  for (const harness of ['omp', 'opencode', 'unknown']) {
    await assert.rejects(opt(harness, true));
  }
  await assert.rejects(opt('codex', 'mode'));
  await assert.rejects(edit({kind: 'interopCallerMode', harness: 'codex', value: false, target: true}));
  const after = await readFile(file, 'utf8');
  assert.equal(after, beforeInvalid);
  assert.match(after, /future = "keep"/);
  assert.doesNotMatch(after, /target = true/);
  await opt('codex', false);
  assert.doesNotMatch(await readFile(file, 'utf8'), /caller_access/);
});

test('Antigravity tools, permission ceiling and target can each be enabled and revoked independently', async t => {
  const dir = await fixture(t);
  const harness = 'antigravity';
  const state = async () => {
    const row = JSON.parse(await native.preferencesSettings(dir)).harnesses.find(h => h.id === harness);
    assert.equal(row.interopRestriction, null);
    return [row.interopInject, row.interopCallerMode, row.interopTarget];
  };
  const set = (change, value) => native.preferencesEditSetting(dir, JSON.stringify({...change, harness, value}));
  const tools = {kind: 'interopHarness', injection: true};
  const caller = {kind: 'interopCallerMode'};
  const target = {kind: 'interopHarness', injection: false};
  assert.deepEqual(await state(), [false, false, false]);
  await set(target, true);
  assert.deepEqual(await state(), [false, false, true]);
  await set(tools, true);
  assert.deepEqual(await state(), [true, false, true]);
  await set(target, false);
  await set(caller, true);
  assert.deepEqual(await state(), [true, true, false]);
  await set(tools, false);
  assert.deepEqual(await state(), [false, true, false]);
  await set(caller, false);
  assert.deepEqual(await state(), [false, false, false]);
});

test('interop settings retain independent overrides and apply all limits or none', async t => {
  const dir = await fixture(t);
  const file = join(dir, 'config.toml');
  await writeFile(file, [
    'version = 1', '[interop]', 'future = "keep"', '[interop.harness.omp]', 'future = "keep"', '',
  ].join('\n'));
  const read = async () => JSON.parse(await native.preferencesSettings(dir));
  const edit = async change => JSON.parse(await native.preferencesEditSetting(dir, JSON.stringify(change)));
  await edit({kind: 'interopHarness', harness: 'omp', injection: false, value: false});
  const omp = (await read()).harnesses.find(h => h.id === 'omp');
  assert.equal(omp.interopTarget, false);
  assert.equal(omp.interopInject, true);
  const limits = {depth: '0', children: '2', live: '9007199254740993'};
  await edit({kind: 'interopLimits', value: limits});
  assert.deepEqual((await read()).interopLimits, limits);
  const before = await readFile(file, 'utf8');
  const opencode = (await read()).harnesses.find(h => h.id === 'opencode');
  assert.equal(opencode.interopInject, null);
  assert.equal(opencode.interopTarget, null);
  await assert.rejects(edit({kind: 'interopHarness', harness: 'opencode', injection: true, value: true}), /shares MCP/);
  const claude = (await read()).harnesses.find(h => h.id === 'claude-code');
  assert.equal(claude.interopInject, true);
  await assert.rejects(edit({kind: 'interopLimits', value: {depth: '5', children: '-1', live: '6'}}), /non-negative whole number/);
  assert.equal(await readFile(file, 'utf8'), before);
  assert.match(before, /future = "keep"[\s\S]*future = "keep"/);
});

test('workspace color scheme survives a fresh read and Follow system removes only the override', async t => {
  const dir = await fixture(t);
  const file = join(dir, 'config.toml');
  await writeFile(file, 'version = 1\nreduce_motion = true\n');
  const read = async () => JSON.parse(await native.preferencesSettings(dir));
  assert.equal((await read()).colorScheme, null);
  for (const value of ['light', 'dark', null]) {
    await native.preferencesEditSetting(dir, JSON.stringify({kind: 'colorScheme', value}));
    assert.equal((await read()).colorScheme, value);
  }
  const saved = await readFile(file, 'utf8');
  assert.doesNotMatch(saved, /color_scheme/);
  assert.match(saved, /reduce_motion = true/);
});

test('busy messages default to Queue and Settings persist the chosen mode', async t => {
  const dir = await fixture(t);
  const file = join(dir, 'config.toml');
  const read = async () => JSON.parse(await native.preferencesSettings(dir));
  const save = async value => JSON.parse(await native.preferencesEditSetting(dir,
    JSON.stringify({kind: 'busyMessageMode', value})));
  assert.equal((await read()).busyMessageMode, 'queue');
  await writeFile(file, 'version = 1\nbusy_message_mode = "steer"\nreduce_motion = true\n');
  assert.equal((await read()).busyMessageMode, 'steer');
  assert.equal((await save('queue')).busyMessageMode, 'queue');
  assert.equal((await read()).busyMessageMode, 'queue');
  assert.equal((await save('steer')).busyMessageMode, 'steer');
  assert.equal((await read()).busyMessageMode, 'steer');
  const saved = await readFile(file, 'utf8');
  assert.match(saved, /busy_message_mode = "steer"/);
  assert.match(saved, /reduce_motion = true/);
});

test('chat text size defaults to 100%, persists independently, and resets by saving 100%', async t => {
  const dir = await fixture(t);
  const file = join(dir, 'config.toml');
  const read = async () => JSON.parse(await native.preferencesSettings(dir));
  const save = async value => JSON.parse(await native.preferencesEditSetting(dir,
    JSON.stringify({kind: 'chatTextSize', value})));
  assert.equal((await read()).chatTextSize, 100);
  const others = ['version = 1', 'profile = "second"', '# Keep this note.', 'color_scheme = "dark"', 'reduce_motion = true',
    'chat_line_length = 90', 'future_top = "keep"', ''].join('\n');
  await writeFile(file, others);
  for (const value of [80, 150, 200]) {
    assert.equal((await save(value)).chatTextSize, value);
    const after = await read();
    assert.deepEqual([after.chatTextSize, after.colorScheme, after.reduceMotion, after.chatLineLength], [value, 'dark', true, 90]);
  }
  const saved = await readFile(file, 'utf8');
  assert.match(saved, /^chat_text_size = 200$/m);
  for (const line of ['profile = "second"', '# Keep this note.', 'future_top = "keep"']) assert.ok(saved.includes(line), line);
  for (const value of [70, 85, 210, 100.5, -10, '120', null]) {
    await assert.rejects(save(value), Error, String(value));
    assert.equal(await readFile(file, 'utf8'), saved);
  }
  assert.equal((await save(100)).chatTextSize, 100);
  assert.equal((await read()).chatTextSize, 100);
  assert.equal(await readFile(file, 'utf8'), others);
});

test('composer glow saves all choices atomically without replacing user TOML', async t => {
  const dir = await fixture(t);
  const file = join(dir, 'config.toml');
  const read = async () => JSON.parse(await native.preferencesSettings(dir)).composerGlow;
  const save = async value => JSON.parse(await native.preferencesEditSetting(dir,
    JSON.stringify({kind: 'composerGlow', value}))).composerGlow;
  const defaults = {enabled: true, working: true, voice: true, waiting: false, palette: 'sunset',
    colors: ['#c39aff', '#46e2d0', '#ffa15e'], source: 'both'};
  assert.deepEqual(await read(), defaults);
  const other = 'version = 1\nreduce_motion = true\n[composer_glow]\n# Keep this\nfuture = 42\n';
  await writeFile(file, other + 'palette = "lime" # palette note\n');
  const custom = {enabled: false, working: false, voice: false, waiting: true, palette: 'custom',
    colors: ['#123456', '#FFFFFF', '#abEF90'], source: 'microphone'};
  assert.deepEqual(await save(custom), custom);
  assert.deepEqual(await read(), custom);
  const saved = await readFile(file, 'utf8');
  assert.ok(saved.includes(other));
  assert.match(saved, /palette = "custom" # palette note/);
  for (const invalid of [{palette: 'other'}, {source: 'output'}, {voice: undefined}, {working: 1},
    {colors: ['#123456']}, {colors: ['#fff000', '#12345g', '#123456']}]) {
    await assert.rejects(save({...custom, ...invalid}));
    assert.equal(await readFile(file, 'utf8'), saved);
  }
  await save({...custom, palette: 'white', source: 'speech'});
  assert.deepEqual(await read(), {...custom, palette: 'white', source: 'speech'});
  await save(defaults);
  assert.deepEqual(await read(), defaults);
  assert.ok((await readFile(file, 'utf8')).includes(other));
  await writeFile(file, 'version = 1\ncomposer_glow = { future = 42 }\n');
  await save(custom);
  assert.deepEqual(await read(), custom);
  assert.match(await readFile(file, 'utf8'), /future = 42/);
});

test('the first setting writes a valid app config and accepts existing inline settings tables', async t => {
  const dir = await fixture(t);
  const data = join(dir, 'new');
  await native.preferencesEditSetting(data, '{"kind":"reduceMotion","value":true}');
  assert.equal(JSON.parse(await native.preferencesSettings(data)).reduceMotion, true);
  const file = join(dir, 'config.toml');
  await writeFile(file, 'version = 1\ninterop = { future = "keep" }\n');
  await native.preferencesEditSetting(dir, '{"kind":"appRules","harness":"codex","value":false}');
  const after = JSON.parse(await native.preferencesSettings(dir));
  assert.equal(after.harnesses.find(h => h.id === 'codex').appRules, false);
  assert.match(await readFile(file, 'utf8'), /future = "keep"/);
});

test('Tools & MCP inventory leaves commands, environment, and connection details in the native store', async t => {
  const dir = await fixture(t);
  await writeFile(join(dir, 'config.toml'), [
    'version = 1',
    '[mcp_servers.notes]', 'command = \"private-command\"', 'args = [\"secret-arg\"]',
    'env = { TOKEN = \"secret-token\" }', 'enabled = false',
    '[remote_hosts.dev]', 'host = \"private.example.org\"', 'allowed_paths = [\"/secret-path\"]', '',
  ].join('\n'));
  assert.deepEqual(JSON.parse(await native.preferencesTools(dir)), {
    servers: [{name: 'notes', enabled: false}],
    remoteHosts: ['dev'],
  });
});
