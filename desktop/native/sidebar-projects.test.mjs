import assert from 'node:assert/strict';
import {cp, mkdir, mkdtemp, readFile, realpath, rm, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';

const native = createRequire(import.meta.url)('./omgui_app.node');

test('project controls migrate pins and sessions without touching the project folder', async t => {
  const root = await mkdtemp(join(tmpdir(), 'omgui-project-controls-'));
  t.after(() => rm(root, {recursive: true, force: true}));
  const data = join(root, 'data'), folder = join(root, 'Garden');
  await mkdir(folder);
  await writeFile(join(folder, 'journal.txt'), 'keep');
  await cp(new URL('../../crates/omgui-bus/tests/fixtures/journal/', import.meta.url), join(data, 'sessions'), {recursive: true});
  const initial = await native.registerNoteFolder(data, folder);
  await native.moveSession(data, 's', initial);
  await native.setProjectPinned(data, initial, true);
  await native.renameProject(data, initial, 'Orchard');
  const session = async () => JSON.parse(await native.listSessions(data)).find(row => row.id === 's');
  assert.equal((await session()).project, 'Orchard');
  assert.deepEqual(await native.listProjectPins(data), ['Orchard']);
  assert.equal(await native.projectSessionFolder(data, 'Orchard'), await realpath(folder));
  await native.deleteProject(data, 'Orchard');
  assert.equal((await session()).project, null);
  assert.deepEqual(await native.listProjectPins(data), []);
  assert.equal(await readFile(join(folder, 'journal.txt'), 'utf8'), 'keep');
});
