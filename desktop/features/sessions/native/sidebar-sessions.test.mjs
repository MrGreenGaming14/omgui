import assert from 'node:assert/strict';
import {cp, mkdir, mkdtemp, readFile, realpath, rm} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';

const native = createRequire(import.meta.url)('../../../native/omgui_app.node');
const journals = new URL('../../../../crates/omgui-bus/tests/fixtures/journal/', import.meta.url);

test('history session changes persist without launching a harness and deletion removes its pin', async t => {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'omgui-sidebar-sessions-')));
  t.after(() => rm(root, {recursive: true, force: true}));
  const profile = join(root, 'profile');
  const folder = join(root, 'Garden');
  await mkdir(folder);
  await cp(journals, join(profile, 'sessions'), {recursive: true});
  const project = await native.registerNoteFolder(profile, folder);
  const load = async () => JSON.parse(await native.listSessions(profile)).find(row => row.id === 's');

  await assert.rejects(native.deleteSession(profile, '../s'), /Invalid local session id/);
  await assert.rejects(native.renameSession(profile, 's', '  '), /Invalid session title/);
  await assert.rejects(native.moveSession(profile, 's', 'Unknown project'), /Project not found/);
  assert.equal((await load()).title, 'New session');
  assert.equal((await load()).project, null);

  const before = JSON.parse(await native.transcript(profile, 's'));
  await native.renameSession(profile, 's', '  Orchard diary  ');
  await native.moveSession(profile, 's', project);
  const changed = await load();
  assert.equal(changed.title, 'Orchard diary');
  assert.equal(changed.project, project);
  assert.equal(changed.bound, false);
  assert.deepEqual(JSON.parse(await native.transcript(profile, 's')).messages, before.messages);

  await native.setProjectPinned(profile, project, true);
  await native.setSessionPinned(profile, 's', true);
  await native.moveSession(profile, 's');
  assert.equal((await load()).project, null);
  assert.deepEqual(await native.projectSessionFolder(profile, project), {folder, available: true});
  await native.deleteSession(profile, 's');
  assert.equal(await load(), undefined);
  await assert.rejects(native.transcript(profile, 's'));
  assert.deepEqual(await native.listSessionPins(profile), []);
  assert.deepEqual(await native.listProjectPins(profile), [project]);
  await native.setProjectPinned(profile, project, false);
  assert.deepEqual(await native.listProjectPins(profile), []);
});

test('native session export and import round-trip without discovery', async t => {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'omgui-session-transfer-')));
  t.after(() => rm(root, {recursive: true, force: true}));
  const profile = join(root, 'profile');
  await cp(journals, join(profile, 'sessions'), {recursive: true});

  try {
    assert.equal(await native.sessionExportExtension(profile, 's', false), 'jsonl');
    assert.equal(await native.sessionExportExtension(profile, 's', true), 'xml');
    await assert.rejects(native.exportSession(profile, 's', 'relative.jsonl', false), /absolute export file path/);
    await assert.rejects(native.importSession(profile, 'relative.jsonl'), /absolute session file path/);

    const jsonlOut = join(root, 'exports', 'session.jsonl');
    const xmlOut = join(root, 'exports', 'session.xml');
    await native.exportSession(profile, 's', jsonlOut, false);
    await native.exportSession(profile, 's', xmlOut, true);

    assert.match(await readFile(jsonlOut, 'utf8'), /"type":"session"/);
    assert.match(await readFile(xmlOut, 'utf8'), /<session/);

    const importedId = await native.importSession(profile, jsonlOut);
    assert.notEqual(importedId, 's');
    const rows = JSON.parse(await native.listSessions(profile));
    const importedRow = rows.find(row => row.id === importedId);
    assert.ok(importedRow);
    assert.equal(importedRow.harness, 'omp');
  } finally {
    await native.shutdown(profile);
  }
});
