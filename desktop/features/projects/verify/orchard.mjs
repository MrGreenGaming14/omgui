import assert from 'node:assert/strict';
import {join} from 'node:path';
import {addon, appData} from '../../../../tooling/driver/isolation.mjs';
import {ready, chooseByKeyboard, expectPage, selectSession} from '../../../../tooling/driver/ui.mjs';
import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';

export async function prepareOrchard(env, root) {
  const native = addon();
  const data = appData(env);
  const rows = JSON.parse(await native.listSessions(data));
  const orchardSession = rows.find(row => row.title === orchard.prompt);
  assert.ok(orchardSession, 'The seeded orchard chat must survive native shutdown');
  await native.createProject(data, 'Orchard', join(root, 'orchard'), '');
  await native.moveSession(data, orchardSession.id, 'Orchard');
  assert.equal(JSON.parse(await native.listSessions(data)).find(row => row.id === orchardSession.id)?.project, 'Orchard');
  await native.shutdown(data);
}

export async function selectOrchard(window) {
  const contents = await ready(window);
  const expanded = await expectPage(contents, 'the Orchard project group', ({button, nav}) =>
    button('Orchard', nav)?.getAttribute('aria-expanded'));
  if (expanded === 'false') await chooseByKeyboard(contents, 'Orchard', 'nav');
  await expectPage(contents, 'the expanded Orchard project group', ({button, nav}) =>
    button('Orchard', nav)?.getAttribute('aria-expanded') === 'true');
  await selectSession(contents, orchard, station);
}
