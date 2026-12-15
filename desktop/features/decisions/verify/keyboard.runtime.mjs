import {tileUI} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames, assertStopped} from '../../../../tooling/driver/fixtures/journal.mjs';
import {exerciseApprovalKeys} from './approval-keys.mjs';

export async function verify({fixture, journal, open, root}) {
  await fixture();
  await journal();
  await open();
  await assertStopped(root);
}

export async function run({window}) {
  return exerciseApprovalKeys(window, {...tileUI, protocolFrames});
}
