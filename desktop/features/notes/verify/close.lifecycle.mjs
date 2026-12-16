import {join} from 'node:path';
import {appData} from '../../../../tooling/driver/isolation.mjs';
import {tileUI} from '../../../../tooling/driver/ui.mjs';
import {exerciseNotesClose} from './notes.mjs';

export const ownsQuit = true;
export const quitEvent = 'will-quit';

export async function verify({open, env}) {
  for (const phase of ['save', 'discard', 'check']) {
    env.OMGUI_SMOKE_NOTES_PHASE = phase;
    await open({timeout: 20_000});
  }
}

export async function run({window, root, complete, electron: {app, BrowserWindow, clipboard, dialog}}) {
  return exerciseNotesClose(window, {app, BrowserWindow, clipboard, dialog},
    process.env.OMGUI_SMOKE_NOTES_PHASE, appData(), join(root, 'orchard'), tileUI, complete);
}
