import assert from 'node:assert/strict';
import {once} from 'node:events';
import {appData, renderer} from '../../../../tooling/driver/isolation.mjs';
import {clickButton, expectPage, mouseClick, screenshot} from '../../../../tooling/driver/ui.mjs';
import {exerciseProfileContrast, seedProfileContrast} from './theme.mjs';

export async function verify({open, env}) {
  await seedProfileContrast(appData(env));
  await open();
}

export async function run({window}) {
  await once(window.webContents, 'did-finish-load');
  assert.equal(window.webContents.getURL(), renderer.href);
  window.setContentSize(1280, 800);
  return exerciseProfileContrast(window, appData(), {clickButton, expectPage, mouseClick, screenshot});
}
