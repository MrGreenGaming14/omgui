import assert from 'node:assert/strict';
import {mkdir, writeFile} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {addon, appData} from '../../../../tooling/driver/isolation.mjs';
import {ready, clickButton, expectPage, mouseClick, pressKey, screenshot} from '../../../../tooling/driver/ui.mjs';
import {exercisePlugins} from './plugins.mjs';

export async function verify({open, env}) {
  const data = appData(env);
  await mkdir(data);
  await writeFile(join(data, 'config.toml'), 'version = 1\n[network.discovery]\nmdns = false\ntailscale = false\n');
  for (const key of ['OMGUI_OPENCODE_PROOF', 'OMGUI_OPENCODE_PROOF_RUN']) {
    if (process.env[key]) env[key] = resolve(process.env[key]);
  }
  assert.equal(Boolean(env.OMGUI_OPENCODE_PROOF), Boolean(env.OMGUI_OPENCODE_PROOF_RUN));
  await open({timeout: 70_000});
}

export async function run({window, electron: {dialog}}) {
  await ready(window);
  return exercisePlugins(window, dialog, addon(), appData(),
    {clickButton, expectPage, mouseClick, pressKey, screenshot});
}
