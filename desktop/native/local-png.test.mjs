import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {mkdir, mkdtemp, realpath, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {promisify} from 'node:util';
import {orchard} from '../smoke-codex.mjs';

const addon = fileURLToPath(new URL('./omgui_app.node', import.meta.url));
const fixture = fileURLToPath(new URL('../smoke-codex.mjs', import.meta.url));
const run = promisify(execFile);
const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==';

test('reopened local history probes and reads PNGs only in its recorded workspace', {
  skip: process.platform !== 'linux', // Requires a profile-local identity independent of the system keychain.
}, async t => {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'omgui-local-png-')));
  t.after(() => rm(root, {recursive: true, force: true}));
  const bin = join(root, 'bin');
  const home = join(root, 'home');
  const folder = join(root, 'orchard');
  const data = join(root, 'data');
  await Promise.all([bin, home, folder].map(path => mkdir(path)));
  const quote = text => `'${text.replaceAll("'", "'\\''")}'`;
  await writeFile(join(bin, 'codex'), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} "$@"\n`, {mode: 0o700});
  await writeFile(join(root, 'private.png'), Buffer.from(png, 'base64'));
  const options = {timeout: 8000, env: {
    OMGUI_SMOKE_ROOT: root,
    PATH: bin,
    HOME: home,
    XDG_DATA_HOME: join(root, 'xdg-data'),
    XDG_CONFIG_HOME: join(root, 'config'),
    XDG_CACHE_HOME: join(root, 'cache'),
    DBUS_SESSION_BUS_ADDRESS: `unix:path=${join(root, 'no-session-bus')}`,
    DBUS_SYSTEM_BUS_ADDRESS: `unix:path=${join(root, 'no-system-bus')}`,
  }};
  const imports = `
    import assert from 'node:assert/strict';
    import {createRequire} from 'node:module';
    import {join} from 'node:path';
    import {writeFile} from 'node:fs/promises';
    const [addon, data, folder, root, id, png] = process.argv.slice(1);
    const native = createRequire(import.meta.url)(addon);
  `;
  const {stdout} = await run(process.execPath, ['--input-type=module', '-e', imports + `
    try {
      const session = await native.startSession(data, 'codex', folder);
      await native.send(data, session, ${JSON.stringify(orchard.prompt)});
      process.stdout.write(session);
    } finally { await native.shutdown(data); }
  `, addon, data, folder], options);
  await run(process.execPath, ['--input-type=module', '-e', imports + `
    try {
      assert.equal(JSON.parse(await native.transcript(data, id)).messages[0].text, ${JSON.stringify(orchard.prompt)});
      assert.equal(await native.probeSessionPng(data, id, 'orbit.png'), 'missing');
      assert.equal(await native.probeSessionPng(data, id, join(root, 'private.png')), 'disallowed');
      const absolute = join(folder, 'orbit.png');
      await writeFile(absolute, Buffer.from(png, 'base64'));
      assert.equal(await native.probeSessionPng(data, id, 'orbit.png'), 'ready');
      assert.equal((await native.readSessionPng(data, id, absolute)).toString('base64'), png);
      assert.equal((await native.readSessionPng(data, id, '../private.png')) ?? null, null);
    } finally { await native.shutdown(data); }
  `, addon, data, folder, root, stdout, png], options);
});
