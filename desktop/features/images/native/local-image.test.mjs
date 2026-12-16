import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {mkdir, mkdtemp, realpath, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {promisify} from 'node:util';
import {localImages} from '../verify/image.mjs';
import {orchard} from '../../../../tooling/driver/fixtures/codex.mjs';

export const platforms = ['linux'];

const addon = fileURLToPath(new URL('../../../native/omgui_app.node', import.meta.url));
const fixture = fileURLToPath(new URL('../../../../tooling/driver/fixtures/codex.mjs', import.meta.url));
const run = promisify(execFile);

test('reopened local history only inspects verified rasters in its recorded workspace', {
  skip: process.platform !== 'linux',
}, async t => {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'omgui-local-image-')));
  t.after(() => rm(root, {recursive: true, force: true}));
  const bin = join(root, 'bin');
  const home = join(root, 'home');
  const folder = join(root, 'orchard');
  const data = join(root, 'data');
  await Promise.all([bin, home, folder].map(path => mkdir(path)));
  const quote = text => `'${text.replaceAll("'", "'\\''")}'`;
  await writeFile(join(bin, 'codex'), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} "$@"\n`, {mode: 0o700});
  const outside = 'private.webp';
  await writeFile(join(root, outside), Buffer.from(localImages.find(image => image.format === 'WebP').base64, 'base64'));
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
    import {writeFile, symlink, link} from 'node:fs/promises';
    const [addon, data, folder, root, id, fixtures, outside] = process.argv.slice(1);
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
      assert.equal(await native.probeSessionImage(data, id, join(root, outside)), 'disallowed');
      assert.equal((await native.readSessionImage(data, id, '../' + outside)) ?? null, null);
      const preview = (kind, value) => native.surfacesPreview(data, id, kind, value);
      const open = async file => JSON.parse(await native.surfacesOpenSessionFile(data, id, file));
      const tabs = async () => JSON.parse(await native.surfacesSnapshot(data, id)).open;
      assert.equal(await preview('url', 'https://example.invalid/'), null);
      assert.equal((await tabs()).length, 0);
      await symlink(join(root, outside), join(folder, 'link.webp'));
      await link(join(root, outside), join(folder, 'linked.webp'));
      for (const file of ['../' + outside, join(root, outside), 'link.webp', 'linked.webp']) {
        assert.equal(await preview('file', file), null);
        await assert.rejects(open(file));
      }
      for (const {file, base64, format, width, height} of JSON.parse(fixtures)) {
        assert.equal(await native.probeSessionImage(data, id, file), 'missing');
        const absolute = join(folder, file);
        await writeFile(absolute, Buffer.from(base64, 'base64'));
        assert.equal(await native.probeSessionImage(data, id, absolute), 'ready');
        for (const path of [file, absolute]) {
          const image = await native.readSessionImage(data, id, path);
          assert.deepEqual([image.format, image.width, image.height, image.bytes.toString('base64')], [format, width, height, base64]);
        }
        const count = (await tabs()).length;
        const card = await preview('file', file);
        assert.deepEqual([card.width, card.height, card.data.readUInt32BE(0)], [width, height, 0x89504e47]);
        assert.equal((await tabs()).length, count, 'rendering a preview does not open a tab');
        const entry = await open(file);
        assert.equal(entry.shared, false);
        assert.equal((await open(absolute)).uri, entry.uri);
        assert.equal((await tabs()).length, count + 1);
        assert.equal((await preview('surface', entry.uri)).uri, entry.uri);
        assert.equal(await native.surfacesPreview(data, 'other', 'surface', entry.uri), null);
        await native.surfacesClose(data, id, entry.uri);
        assert.equal(await preview('surface', entry.uri), null);
      }
      // An agent may show a file outside the session folder by absolute path. Its
      // card previews and focuses that tab; nothing else outside the folder opens.
      const shown = JSON.parse(await native.surfacesOpenFile(data, id, join(root, outside)));
      assert.equal((await preview('file', join(root, outside))).uri, shown.uri);
      assert.equal((await open(join(root, outside))).uri, shown.uri);
      assert.equal(await native.surfacesPreview(data, 'other', 'file', join(root, outside)).catch(() => null), null);
      await native.surfacesClose(data, id, shown.uri);
      await assert.rejects(open(join(root, outside)));
      await writeFile(join(folder, 'active.jpg'), '<svg xmlns="http://www.w3.org/2000/svg" onload="doNotRun()"/>');
      assert.equal(await native.probeSessionImage(data, id, 'active.jpg'), 'unsupported');
      assert.equal((await native.readSessionImage(data, id, 'active.jpg')) ?? null, null);
    } finally { await native.shutdown(data); }
  `, addon, data, folder, root, stdout, JSON.stringify(localImages), outside], options);
});
