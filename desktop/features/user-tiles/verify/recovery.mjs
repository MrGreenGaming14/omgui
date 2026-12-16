import assert from 'node:assert/strict';
import {readFile, writeFile, rename} from 'node:fs/promises';
import {join} from 'node:path';
import {appData} from '../../../../tooling/driver/isolation.mjs';
import {ready, tileUI} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames, assertStopped} from '../../../../tooling/driver/fixtures/journal.mjs';
import {exerciseUserTileRestart} from './user-tile.mjs';

const tileCheckpoint = root => join(root, 'user-tile-smoke.json');

function restartTileScript(env, scriptPath) {
  return {
    original: join(appData(env), 'profiles', 'default', scriptPath),
    backup: join(env.OMGUI_SMOKE_ROOT, 'held-user-tile.rhai'),
  };
}

export async function recover({root, env, open, fixture, journal}) {
  await fixture();
  await journal();
  await open();
  const frames = await assertStopped(root);
  const {scriptPath} = JSON.parse(await readFile(tileCheckpoint(root), 'utf8'));
  const {original, backup} = restartTileScript(env, scriptPath);
  await rename(original, backup);
  await open({flags: ['--user-tile-restart'], timeout: 12_000});
  assert.deepEqual(await protocolFrames(root), frames, 'Reading restored tiles must not launch or contact a harness');
}

export async function restore(window, root, consent, exercise) {
  const checkpoint = tileCheckpoint(root);
  if (process.argv.includes('--user-tile-restart')) {
    await ready(window);
    const saved = JSON.parse(await readFile(checkpoint, 'utf8'));
    const {original, backup} = restartTileScript(process.env, saved.scriptPath);
    await exerciseUserTileRestart(window, consent, tileUI, saved, () => rename(backup, original));
  } else {
    const instances = await exercise();
    await writeFile(checkpoint, JSON.stringify(instances));
  }
}
