import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {cp, mkdir, mkdtemp, realpath, rename, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {promisify} from 'node:util';

// Exercise the real native registry + journal with the existing offline adapter fixture.
// Isolate both identity and adapter lookup from the developer's profile.
test('project launches and tool roots stay tied to a canonical cwd across folder loss, restart and repair', {
  skip: process.platform !== 'linux',
}, async t => {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'omgui-project-root-')));
  t.after(() => rm(root, {recursive: true, force: true}));
  const bin = join(root, 'bin');
  await Promise.all(['bin', 'home', 'orchard', 'station'].map(dir => mkdir(join(root, dir))));
  const fixture = fileURLToPath(new URL('../smoke-codex.mjs', import.meta.url));
  const quote = arg => `'${arg.replaceAll("'", "'\\''")}'`;
  await writeFile(join(bin, 'codex'), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} "$@"\n`, {mode: 0o700});
  const addon = fileURLToPath(new URL('./omgui_app.node', import.meta.url));
  const data = join(root, 'station', 'profile');
  const foreign = join(root, 'foreign');
  const exec = promisify(execFile);
  // Shutdown is final for a profile in one process. Reopen the same on-disk
  // registry and journals in a new Node process for each restart.
  const run = async (profile, source, ...args) => {
    const {stdout} = await exec(process.execPath, ['--input-type=module', '-e', `
    import assert from 'node:assert/strict';
    import {createRequire} from 'node:module';
    import {rm, symlink} from 'node:fs/promises';
    import {join} from 'node:path';
    const [addon, root, data, ...args] = process.argv.slice(1);
    const native = createRequire(import.meta.url)(addon);
    const orchard = join(root, 'orchard'), station = join(root, 'station');
    const replacement = join(root, 'orchard-replacement');
    try {
      ${source}
    } finally {
      await native.shutdown(data);
    }
    `, addon, root, profile, ...args], {env: {
      PATH: bin, HOME: join(root, 'home'), OMGUI_SMOKE_ROOT: root,
      DBUS_SESSION_BUS_ADDRESS: `unix:path=${join(root, 'no-session-bus')}`,
      DBUS_SYSTEM_BUS_ADDRESS: `unix:path=${join(root, 'no-system-bus')}`,
      TOKIO_WORKER_THREADS: '1', RAYON_NUM_THREADS: '1', UV_THREADPOOL_SIZE: '1',
    }, timeout: 12_000});
    return stdout.trim();
  };

  const {orchardProject, a, b} = JSON.parse(await run(data, `
      const orchardProject = await native.registerNoteFolder(data, orchard);
      const a = await native.startSession(data, 'codex', orchard);
      const b = await native.startSession(data, 'codex', station);
      assert.equal(await native.sessionProjectRoot(data, a), orchard);
      assert.equal(await native.sessionProjectRoot(data, a, true), orchard);
      assert.equal(await native.sessionProjectRoot(data, a, undefined, orchardProject), orchard);
      await assert.rejects(native.sessionProjectRoot(data, a, undefined, 'Station'), /no longer belongs/);
      // A Recents row carries the project name; presenting it resolves the same checkout.
      const rows = JSON.parse(await native.listSessions(data));
      assert.equal(rows.find(row => row.id === a)?.project, orchardProject);
      assert.equal(rows.find(row => row.id === b)?.project, null);
      await assert.rejects(native.sessionProjectRoot(data, b), /unavailable/);
      await assert.rejects(native.sessionProjectRoot(data, b, undefined, orchardProject), /unavailable/);
      await assert.rejects(native.sessionProjectRoot(data, '../orchard'), /Invalid local session id/);
      await assert.rejects(native.startSession(data, 'codex', station, undefined, orchardProject), /uses .*orchard/);
      process.stdout.write(JSON.stringify({orchardProject, a, b}));
  `));

  await rename(join(root, 'orchard'), join(root, 'orchard-replacement'));
  await run(data, `
      const [orchardProject, a, b] = args;
      assert.deepEqual(await native.projectSessionFolder(data, orchardProject), {folder: orchard, available: false});
      await assert.rejects(native.startSession(data, 'codex', station, undefined, orchardProject),
        error => /unavailable/.test(error.message) && error.message.includes(orchard));
      await assert.rejects(native.repairProjectFolder(data, orchardProject, station, replacement), /changed/);
      await assert.rejects(native.sessionProjectRoot(data, a), /unavailable/);
      await assert.rejects(native.sessionProjectRoot(data, a, undefined, orchardProject), /unavailable/);
      // The checkout a panel is showing is checked before its missing folder is.
      await assert.rejects(native.sessionProjectRoot(data, a, undefined, 'Station'), /no longer belongs/);
      await symlink(station, orchard, 'dir');
      assert.deepEqual(await native.projectSessionFolder(data, orchardProject), {folder: orchard, available: false});
      await assert.rejects(native.startSession(data, 'codex', orchard, undefined, orchardProject), /unavailable/);
      await assert.rejects(native.sessionProjectRoot(data, a), /unavailable/);
      await rm(orchard);
      const broad = await native.createProject(data, 'Broad workspace', root, '');
      await native.moveSession(data, b, broad);
      await assert.rejects(native.sessionProjectRoot(data, b), /no longer matches/);
      await assert.rejects(native.sessionProjectRoot(data, b, undefined, broad), /no longer matches/);
      await assert.rejects(native.sessionProjectRoot(data, b, undefined, orchardProject), /no longer belongs/);
      const stationProject = await native.createProject(data, 'Station', station, '');
      await native.moveSession(data, b, stationProject);
      assert.equal(await native.sessionProjectRoot(data, b), station);
      assert.equal(await native.sessionProjectRoot(data, b, undefined, stationProject), station);
      await assert.rejects(native.sessionProjectRoot(data, b, undefined, broad), /no longer belongs/);
      await assert.rejects(native.sessionProjectRoot(data, b, true), /unavailable/);

      assert.equal(await native.repairProjectFolder(data, orchardProject, orchard, replacement), replacement);
      await assert.rejects(native.repairProjectFolder(data, orchardProject, replacement, station), /available again/);
  `, orchardProject, a, b);

  const repaired = await run(data, `
      const [orchardProject, a] = args;
      assert.deepEqual(await native.projectSessionFolder(data, orchardProject), {folder: replacement, available: true});
      await assert.rejects(native.sessionProjectRoot(data, a), /no longer matches/);
      await assert.rejects(native.sessionProjectRoot(data, a, undefined, orchardProject), /no longer matches/);
      // The offline process asserts thread/start's cwd equals process.cwd().
      const repaired = await native.startSession(data, 'codex', replacement, undefined, orchardProject);
      assert.equal(JSON.parse(await native.transcript(data, repaired)).cwd, replacement);
      assert.equal(await native.sessionProjectRoot(data, repaired), replacement);
      const reopened = JSON.parse(await native.listSessions(data)).find(row => row.id === repaired);
      assert.equal(reopened?.project, orchardProject);
      // Reopening the chat from Recents presents that row's project and resolves the repaired checkout.
      assert.equal(await native.sessionProjectRoot(data, repaired, undefined, reopened.project), replacement);
      await assert.rejects(native.sessionProjectRoot(data, repaired, undefined, 'Station'), /no longer belongs/);
      process.stdout.write(repaired);
  `, orchardProject, a);

  await cp(data, foreign, {recursive: true, filter: src => src !== join(data, 'node.key')});
  await run(foreign, `
      const [repaired] = args;
      await assert.rejects(native.sessionProjectRoot(data, repaired), /unavailable/);
  `, repaired);
});
