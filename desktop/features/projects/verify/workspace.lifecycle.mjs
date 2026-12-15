import {writeFile, rename} from 'node:fs/promises';
import {join} from 'node:path';
import {ready, tileUI, focusButtonByKeyboard} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {protocolLog} from '../../../../tooling/driver/fixtures/codex.mjs';
import {interceptSessionConsent} from '../../user-tiles/verify/user-tile.mjs';
import {exerciseProjectWorkspace, projectReplacement, seedProjectWorktrees} from './project-workspace.mjs';

export const platforms = ['linux', 'win32'];

export async function verify({fixture, open, env, root}) {
  await fixture();
  await seedProjectWorktrees(root, env);
  await writeFile(protocolLog(root), '');
  await open({timeout: 60_000});
  await rename(join(root, 'orchard'), projectReplacement(root));
  await open({flags: ['--project-workspace-restart'], timeout: 25_000});
}

export async function run({window, root, electron: {dialog}}) {
  const consent = interceptSessionConsent(dialog);
  await ready(window);
  return exerciseProjectWorkspace(window, dialog, consent, {...tileUI, focusButtonByKeyboard, protocolFrames},
    root, process.argv.includes('--project-workspace-restart'));
}
