import assert from 'node:assert/strict';
import {mkdtemp, mkdir, readdir, readFile, realpath, rm, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';

const {listNoteProjects, registerNoteFolder, loadProjectNote, saveProjectNote, listSessions} = createRequire(import.meta.url)('../../../native/omgui_app.node');

async function fixture(t) {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'omgui-notes-')));
  t.after(() => rm(root, {recursive: true, force: true}));
  const data = join(root, 'profile');
  return {root, data, projects: join(data, 'projects')};
}

const list = async data => JSON.parse(await listNoteProjects(data));
const load = async (data, project) => JSON.parse(await loadProjectNote(data, project));
const save = async (data, project, base, text, shared) => JSON.parse(await saveProjectNote(data, project, base.revision, text, shared));

test('folder registration opens an empty project without sessions or project-folder writes', async t => {
  const {root, data, projects} = await fixture(t);
  const folder = join(root, 'My project');
  await mkdir(folder);
  assert.deepEqual(await list(data), []);
  assert.deepEqual(await readdir(root), ['My project']);

  const project = await registerNoteFolder(data, folder);
  assert.equal(project, 'My project');
  assert.equal(await registerNoteFolder(data, folder), project);
  assert.deepEqual(await list(data), [project]);
  const base = await load(data, project);
  assert.equal(base.text, '');
  assert.equal(base.shared, false);
  await save(data, project, base, '# Private\n', false);

  assert.equal(await readFile(join(projects, 'My%20project.ideas.md'), 'utf8'), '# Private\n');
  assert.deepEqual(await readdir(data), ['projects']);
  assert.deepEqual(await readdir(folder), []);
  assert.deepEqual(JSON.parse(await listSessions(data)), []);
});

test('existing project names and note-only files survive registration, sharing changes and CRLF', async t => {
  const {root, data, projects} = await fixture(t);
  const folder = join(root, 'repo');
  await mkdir(folder);
  await mkdir(projects, {recursive: true});
  const legacy = join(projects, 'Release%20%2F%20plan.json');
  const legacyNote = join(projects, 'Release%20%2F%20plan.ideas.md');
  const settings = {folder, instructions: 'Keep these', pinned: [{path: 'doc.md'}], future: {enabled: true}};
  const markdown = Buffer.from('# Notes\r\n📝 hi\r\n');
  await writeFile(legacy, JSON.stringify(settings));
  await writeFile(legacyNote, markdown);
  await writeFile(join(projects, 'Note%20only.ideas.md'), 'File without settings');

  assert.deepEqual(await list(data), ['Note only', 'Release / plan']);
  assert.equal((await load(data, 'Note only')).text, 'File without settings');
  const project = await registerNoteFolder(data, folder);
  assert.equal(project, 'Release / plan');
  const base = await load(data, project);
  assert.equal(base.shared, false);
  assert.equal(base.text, markdown.toString());
  const enabled = await save(data, project, base, base.text, true);
  assert.deepEqual(await load(data, project), enabled);
  assert.equal(enabled.shared, true);
  assert.deepEqual(await readFile(legacyNote), markdown);
  assert.deepEqual(JSON.parse(await readFile(legacy, 'utf8')), {...settings, ideas_in_context: true});

  const disabled = await save(data, project, enabled, enabled.text, false);
  assert.equal(disabled.shared, false);
  assert.deepEqual(await readFile(legacyNote), markdown);
  assert.deepEqual(JSON.parse(await readFile(legacy, 'utf8')), settings);
});

test('stale text or sharing never clobbers current data', async t => {
  const {root, data, projects} = await fixture(t);
  const project = await registerNoteFolder(data, root);
  const notePath = join(projects, `${project}.ideas.md`);
  const settingsPath = join(projects, `${project}.json`);
  const missing = await load(data, project);
  await writeFile(notePath, '');
  await assert.rejects(save(data, project, missing, 'overwrite', true), {message: 'Project notes changed on disk since they were loaded.'});
  assert.equal(await readFile(notePath, 'utf8'), '');
  assert.equal(JSON.parse(await readFile(settingsPath, 'utf8')).ideas_in_context, undefined);

  const base = await load(data, project);
  await writeFile(notePath, '外部のノート\n');
  await assert.rejects(save(data, project, base, 'overwrite', true), /changed on disk/);
  assert.equal(await readFile(notePath, 'utf8'), '外部のノート\n');
  assert.equal(JSON.parse(await readFile(settingsPath, 'utf8')).ideas_in_context, undefined);

  const latest = await load(data, project);
  const current = await save(data, project, latest, latest.text, true);
  await assert.rejects(save(data, project, latest, 'local draft', false), /changed on disk/);
  assert.deepEqual(await load(data, project), current);
});

test('folder-name collisions do not adopt old notes, and ambiguous folders do not register new projects', async t => {
  const {root, data, projects} = await fixture(t);
  const folder = join(root, 'repo');
  await mkdir(folder);
  await mkdir(projects, {recursive: true});
  await writeFile(join(projects, 'repo.ideas.md'), 'Another project’s private note');
  const project = await registerNoteFolder(data, folder);
  assert.equal(project, 'repo 2');
  assert.equal((await load(data, project)).text, '');
  assert.equal((await load(data, 'repo')).text, 'Another project’s private note');

  await writeFile(join(projects, 'duplicate.json'), JSON.stringify({folder}));
  await assert.rejects(registerNoteFolder(data, folder), /more than one project/);
  assert.deepEqual(await list(data), ['duplicate', 'repo', 'repo 2']);
});

test('simultaneous saves from one baseline cannot overwrite each other', async t => {
  const {root, data} = await fixture(t);
  const project = await registerNoteFolder(data, root);
  const base = await load(data, project);
  const [first, second] = await Promise.allSettled([
    save(data, project, base, 'First edit', true),
    save(data, project, base, 'Second edit', false),
  ]);
  const [saved, stale] = first.status === 'fulfilled' ? [first, second] : [second, first];
  assert.equal(saved.status, 'fulfilled');
  assert.equal(stale.status, 'rejected');
  assert.match(stale.reason.message, /changed on disk/);
  assert.deepEqual(await load(data, project), saved.value);
});
