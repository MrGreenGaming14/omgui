import {join} from 'node:path';
import {ready, tileUI} from '../../../../tooling/driver/ui.mjs';
import {exerciseLiveTools} from './live-tools.mjs';

export function before({nativeTheme}) {
  nativeTheme.themeSource = process.argv.includes('--dark') ? 'dark' : 'light';
}

export async function verify({fixture, open}) {
  await fixture('omp', new URL('./live-tools.mjs', import.meta.url));
  await open();
}

export async function run({window, root, electron: {dialog}}) {
  dialog.showOpenDialog = async () => ({canceled: false, filePaths: [join(root, 'orchard')]});
  await ready(window);
  return exerciseLiveTools(window, 'command', tileUI);
}
