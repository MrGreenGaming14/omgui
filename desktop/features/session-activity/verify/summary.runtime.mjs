import {addon, appData} from '../../../../tooling/driver/isolation.mjs';
import {waitFor, ready, clickButton, expectPage} from '../../../../tooling/driver/ui.mjs';
import {exerciseSessionSummary} from './session-summary.mjs';

export async function verify({fixture, open}) {
  await fixture('omp', new URL('./session-summary.mjs', import.meta.url));
  await open();
}

export async function run({window}) {
  await ready(window);
  return exerciseSessionSummary(window, addon(), appData(),
    {clickButton, expectPage, waitFor});
}
