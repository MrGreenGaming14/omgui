import assert from 'node:assert/strict';
import {mkdtemp, readFile, rm, stat, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';

const native = createRequire(import.meta.url)('../../../native/omgui_app.node');

async function fixture(t) {
  const dir = await mkdtemp(join(tmpdir(), 'omgui-session-pins-'));
  t.after(() => rm(dir, {recursive: true, force: true}));
  return dir;
}

test('reads release session pins and persists additions and removals without changing other settings', async t => {
  const dir = await fixture(t);
  const file = join(dir, 'config.toml');
  await writeFile(file, [
    'version = 1',
    'pinned = ["legacy-session"]',
    'pinned_projects = ["fixture-project"]',
    '# Keep this comment.',
    'chat_line_length = 65',
    '[interop]',
    'enabled = false',
    'future_interop = "keep"',
    '',
  ].join('\n'));

  assert.deepEqual(await native.listSessionPins(dir), ['legacy-session']);
  await native.setSessionPinned(dir, 'new-session', true);
  assert.deepEqual((await native.listSessionPins(dir)).sort(), ['legacy-session', 'new-session']);
  await native.setSessionPinned(dir, 'legacy-session', false);
  assert.deepEqual(await native.listSessionPins(dir), ['new-session']);
  assert.match(await readFile(file, 'utf8'), /^pinned\s*=\s*\[\s*"new-session"\s*\]/m);
  await native.setSessionPinned(dir, 'new-session', false);
  assert.deepEqual(await native.listSessionPins(dir), []);

  const saved = await readFile(file, 'utf8');
  assert.match(saved, /^pinned_projects\s*=\s*\[\s*"fixture-project"\s*\]/m);
  assert.match(saved, /^# Keep this comment\.$/m);
  assert.match(saved, /^chat_line_length\s*=\s*65$/m);
  assert.match(saved, /\[interop\]\nenabled\s*=\s*false\nfuture_interop\s*=\s*"keep"/);
});

test('reading pins does not initialize a missing app config or data directory', async t => {
  const root = await fixture(t);
  const dir = join(root, 'data');
  assert.deepEqual(await native.listSessionPins(root), []);
  await assert.rejects(stat(join(root, 'config.toml')), {code: 'ENOENT'});
  assert.deepEqual(await native.listSessionPins(dir), []);
  await assert.rejects(stat(dir), {code: 'ENOENT'});

  await native.setSessionPinned(dir, 'first-session', true);
  assert.deepEqual(await native.listSessionPins(dir), ['first-session']);
});

test('pin operations reject invalid config instead of replacing it', async t => {
  const dir = await fixture(t);
  const file = join(dir, 'config.toml');
  const malformed = 'version = 1\npinned = ["legacy-session", 42]\n';
  await writeFile(file, malformed);
  await assert.rejects(native.listSessionPins(dir), /Read app config/);
  await assert.rejects(native.setSessionPinned(dir, 'new-session', true), /Read app config/);
  assert.equal(await readFile(file, 'utf8'), malformed);
});
