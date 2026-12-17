import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
import {shellQuote} from '../../../../tooling/driver/isolation.mjs';
import {waitFor, ready, clickButton, evaluate, expectPage, selectSession} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';

export const addonCanary = true;

export async function verify({fixture, journal, open, env, root}) {
  env.OMGUI_SMOKE_USAGE = '1';
  const at = Date.now();
  const live = JSON.stringify({generatedAt: at, reports: [{
    provider: 'anthropic', fetchedAt: at, metadata: {credentialId: 'invalid-id'},
    resetCredits: {availableCount: 2, redeemableCount: 1},
  }]});
  await writeFile(join(env.PATH, 'omp'), `#!/bin/sh
  case "$*" in
    'usage --json') printf '%s\\n' ${shellQuote(live)} ;;
    'usage --history --days 1 --json') printf '%s\\n' '{"entries":[]}' ;;
    *) exit 127 ;;
  esac
  `, {mode: 0o700});
  const agy = JSON.stringify({status: 'SUCCESS', command: {name: 'usage', data: {
    groups: [{name: 'Gemini Models', buckets: [
      {window: 'weekly', remaining_fraction: 0.75},
      {window: '5h', remaining_fraction: 0.5},
    ]}],
  }}});
  await writeFile(join(env.PATH, 'agy'), `#!/bin/sh
  [ "$*" = 'usage --json' ] || exit 127
  [ ! -e "$OMGUI_SMOKE_ROOT/agy-read" ] || exit 1
  : > "$OMGUI_SMOKE_ROOT/agy-read"
  /bin/sleep 5.5
  printf '%s\\n' ${shellQuote(agy)}
  `, {mode: 0o700});
  await fixture();
  await journal();
  await open({timeout: 55_000});
  assert.deepEqual(await protocolFrames(root), [], 'Reading saved Usage must not launch or contact a harness');
}

export async function run({window, electron: {dialog}}) {
  const contents = await ready(window);
  await selectSession(contents, orchard, station);
  await clickButton(contents, 'Details', 'nav');
  await expectPage(contents, 'saved session tokens and unknown spend in Usage without a model turn',
    ({visible}, tokens) => {
      const panel = document.querySelector('dialog[open][aria-label="Usage"]');
      return visible(panel) && panel.innerText.includes(`Session · Not reported · ${tokens} tokens`);
    }, '17');
  const quotaVisible = stale => evaluate(contents, ({visible}, stale) => {
    const panel = document.querySelector('dialog[open][aria-label="Usage"]');
    if (!visible(panel) || panel.innerText.includes('Reading subscriptions and usage…')) return false;
    const rows = [...panel.querySelectorAll('.usage-limit')];
    return [['7d', '25%'], ['5h', '50%']].every(([window, percent]) => rows.some(row =>
      row.innerText.includes(`Gemini Models · ${window}`) && row.innerText.includes(`${percent} used`) &&
      (stale ? /last reported .+ ago/.test(row.innerText) : !row.innerText.includes('last reported'))));
  }, stale);
  await waitFor(() => quotaVisible(false), () => 'Expected both Antigravity quota windows after a 5.5s CLI read', 10_000);
  await delay(30_000);
  for (let refresh = 0; refresh < 2; refresh++) {
    await clickButton(contents, 'Refresh');
    await waitFor(() => quotaVisible(true), () => 'Expected both Antigravity quota windows with their age after a failed refresh');
  }
  await expectPage(contents, 'usable reset explains the invalid credential rather than offering a spend action',
    ({visible}, reason) => {
      const panel = document.querySelector('dialog[open][aria-label="Usage"]');
      return visible(panel) && panel.innerText.includes('2 saved resets, 1 usable now') &&
        panel.innerText.includes(reason) &&
        ![...panel.querySelectorAll('button')].some(button => button.textContent.includes('Use a reset'));
    }, 'no valid credential ID');
}
