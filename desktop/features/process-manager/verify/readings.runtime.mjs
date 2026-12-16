import {ready, tileUI} from '../../../../tooling/driver/ui.mjs';
import {exerciseProcessManager} from './process-manager.mjs';

export const platforms = ['linux', 'win32'];

export async function run({window, electron: {ipcMain}}) {
  const contents = await ready(window);
  return exerciseProcessManager(contents, ipcMain, tileUI);
}
