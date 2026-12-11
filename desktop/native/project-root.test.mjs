import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {mkdir, mkdtemp, realpath, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {promisify} from 'node:util';

// Exercise the real native registry + journal with the existing offline adapter fixture.
// Isolate both identity and adapter lookup from the developer's profile.
test('a session grants access only to its registered local project, never its recorded cwd', {
  skip: process.platform !== 'linux' && 'Requires Linux project-root descriptor pinning and a profile-local identity',
}, async t => {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'omgui-project-root-')));
  t.after(() => rm(root, {recursive: true, force: true}));
  const bin = join(root, 'bin');
  await Promise.all(['bin', 'home', 'orchard', 'station'].map(dir => mkdir(join(root, dir))));
  const fixture = fileURLToPath(new URL('../smoke-codex.mjs', import.meta.url));
  const quote = arg => `'${arg.replaceAll("'", "'\\''")}'`;
  await writeFile(join(bin, 'codex'), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} "$@"\n`, {mode: 0o700});
  const addon = fileURLToPath(new URL('./omgui_app.node', import.meta.url));
  await promisify(execFile)(process.execPath, ['--input-type=module', '-e', `
    import assert from 'node:assert/strict';
    import {createRequire} from 'node:module';
    import {cp, rename, rm, symlink} from 'node:fs/promises';
    import {join} from 'node:path';
    const [addon, root] = process.argv.slice(1), native = createRequire(import.meta.url)(addon);
    const data = join(root, 'data'), foreign = join(root, 'foreign');
    const orchard = join(root, 'orchard'), station = join(root, 'station');
    try {
      await native.registerNoteFolder(data, orchard);
      const a = await native.startSession(data, 'codex', orchard);
      const b = await native.startSession(data, 'codex', station);
      assert.equal(await native.sessionProjectRoot(data, a), orchard);
      assert.equal(await native.sessionProjectRoot(data, a, true), orchard);
      await assert.rejects(native.sessionProjectRoot(data, b), /unavailable/);
      await assert.rejects(native.sessionProjectRoot(data, '../orchard'), /Invalid local session id/);
      await rename(orchard, orchard + '.moved');
      await assert.rejects(native.sessionProjectRoot(data, a), /unavailable/);
      await symlink(station, orchard, 'dir');
      await assert.rejects(native.sessionProjectRoot(data, a), /unavailable/);
      await rm(orchard);
      const broad = await native.createProject(data, 'Broad workspace', root, '');
      await native.moveSession(data, b, broad);
      assert.equal(await native.sessionProjectRoot(data, b), root);
      await assert.rejects(native.sessionProjectRoot(data, b, true), /unavailable/);
      await rename(orchard + '.moved', orchard);
      await native.send(data, a, 'Plan the orchard pilot');
      await native.shutdown(data);
      await cp(data, foreign, {recursive: true, filter: src => src !== join(data, 'node.key')});
      await assert.rejects(native.sessionProjectRoot(foreign, a), /unavailable/);
      await native.shutdown(foreign);
    } finally { await native.shutdown(data); }
  `, addon, root], {env: {
    PATH: bin, HOME: join(root, 'home'), OMGUI_SMOKE_ROOT: root,
    DBUS_SESSION_BUS_ADDRESS: `unix:path=${join(root, 'no-session-bus')}`,
    DBUS_SYSTEM_BUS_ADDRESS: `unix:path=${join(root, 'no-system-bus')}`,
    TOKIO_WORKER_THREADS: '1', RAYON_NUM_THREADS: '1', UV_THREADPOOL_SIZE: '1',
  }, timeout: 12_000});
});
