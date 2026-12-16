import {mkdir} from 'node:fs/promises';
import {addon, appData} from '../../../../tooling/driver/isolation.mjs';
import {ready, tileUI} from '../../../../tooling/driver/ui.mjs';
import {exerciseSessionActivity, prepareSessionActivity} from './session-activity.mjs';

export const platforms = ['linux', 'win32'];
const activityTimelineReads = [];

export function before({ipcMain, nativeTheme}) {
  nativeTheme.themeSource = process.argv.includes('--dark') ? 'dark' : 'light';
  const handle = ipcMain.handle.bind(ipcMain);
  ipcMain.handle = (channel, listener) => {
    if (channel === 'omgui:sessionTimeline') {
    return handle(channel, (event, id, revision) => {
      activityTimelineReads.push({id, revision});
      return listener(event, id, revision);
    });
    }
    return handle(channel, listener);
  };
}

export async function verify({fixture, open, env, root}) {
  await fixture('omp', new URL('./session-activity.mjs', import.meta.url));
  const native = addon();
  const data = appData(env);
  await mkdir(data);
  try {
    await prepareSessionActivity(native, data, root);
  } finally {
    await native.shutdown(data);
  }
  await open({timeout: 100_000});
  await open({flags: ['--session-activity-reopened', '--dark'], timeout: 20_000});
}

export async function run({window, metric}) {
  await ready(window);
  return exerciseSessionActivity(window, addon(), appData(), {...tileUI, metric},
    activityTimelineReads, process.argv.includes('--session-activity-reopened'));
}
