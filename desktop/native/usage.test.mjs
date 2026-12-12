import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {mkdir, mkdtemp, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {DatabaseSync} from 'node:sqlite';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {promisify} from 'node:util';

const run = promisify(execFile);
const addon = fileURLToPath(new URL('./omgui_app.node', import.meta.url));
const realOmp = process.env.OMGUI_TEST_OMP;

async function workspace(t) {
  const dir = await mkdtemp(join(tmpdir(), 'omgui-usage-'));
  t.after(() => rm(dir, {recursive: true, force: true}));
  const home = join(dir, 'home');
  const agent = join(home, 'agent');
  await mkdir(agent, {recursive: true});
  // No inherited provider API keys, auth broker settings, or user credential directories.
  const env = {PATH: process.env.PATH, HOME: home, USERPROFILE: home, PI_CODING_AGENT_DIR: agent, OMP_PROFILE: 'default'};
  async function useExecutable(exe, native = false) {
    await writeFile(join(dir, 'config.toml'), `version = 1\n[harness.executables]\nomp = ${JSON.stringify(exe)}\n`
      + (native ? ['codex', 'claude-code', 'antigravity', 'opencode', 'omp2', 'gemini'].map(id => `${id} = ${JSON.stringify(exe)}`).join('\n') : ''));
  }
  async function report(mode) {
    const {stdout} = await run(process.execPath, ['-e', `
      const [addon, dir, mode] = process.argv.slice(1);
      require(addon).usageReport(dir, mode).then(json => process.stdout.write(json), error => {
        console.error(error.message);
        process.exitCode = 1;
      });
    `, addon, dir, mode], {cwd: dir, env, timeout: 10_000});
    return JSON.parse(stdout);
  }
  return {dir, env, agent, useExecutable, report};
}

const old = 1_801_000_000_000;
const newer = old + 300_000;
const seedHistory = [
  {recordedAt: newer, provider: 'anthropic', accountKey: 'private-workspace', email: 'alice@example.test', limitId: 'anthropic:5h', label: '5 Hour', windowLabel: '5 Hour', usedFraction: 0.31},
  {recordedAt: old, provider: 'anthropic', accountKey: 'private-workspace', email: 'alice@example.test', limitId: 'anthropic:5h', label: '5 Hour', windowLabel: '5 Hour', usedFraction: 0.91},
  {recordedAt: newer, provider: 'anthropic', accountKey: 'private-workspace', email: 'alice@example.test', limitId: 'anthropic:7d', label: '7 Day', windowLabel: '7 Day', usedFraction: 0, resetsAt: newer + 1_000},
  {recordedAt: newer, provider: 'anthropic', accountKey: 'second-private-account', limitId: 'anthropic:7d', label: '7 Day', windowLabel: '7 Day'},
  {recordedAt: newer, provider: 'openai-codex', accountKey: 'codex-account-key', limitId: 'codex:primary', label: 'Primary', windowLabel: '5 hours', usedFraction: 0.62},
];

function assertHistory(report, recordedAt, resetsAt) {
  assert.equal(report.generatedAt, recordedAt);
  assert.equal(report.reportError, null);
  const [provider] = report.providers;
  assert.equal(provider.name, 'Anthropic');
  assert.equal(provider.accounts.length, 2);
  const linked = provider.accounts.find(account => account.label === 'a•••@e•••.test');
  assert.deepEqual(linked.limits.map(limit => [limit.window, limit.fraction, limit.resetsAt]), [['5h', 0.31, null], ['7d', 0, resetsAt]]);
  assert.equal(provider.accounts.find(account => account !== linked).limits[0].fraction, null);
  const codex = report.providers.find(provider => provider.id === 'openai-codex').accounts[0].limits[0];
  assert.deepEqual([codex.window, codex.fraction], ['5h', 0.62]);
  assert.ok(!/private-workspace|second-private-account|alice@example/.test(JSON.stringify(report)));
}

test('native usage distinguishes persisted windows, real zero, unknown values, and command errors', {skip: process.platform === 'win32'}, async t => {
  const {dir, useExecutable, report} = await workspace(t);
  const omp = join(dir, 'omp-fixture');
  await writeFile(omp, `#!/bin/sh
case "$*" in
  'usage --history --days 1 --json') exec /bin/cat history.json ;;
  'usage --json') exec /bin/cat live.json ;;
  'login status') printf 'Logged in using ChatGPT\\n' ;;
  *) exit 2 ;;
esac
`, {mode: 0o755});
  await useExecutable(omp, true);
  await mkdir(join(dir, 'profiles', 'default'), {recursive: true});
  await writeFile(join(dir, 'profiles', 'default', 'profile.toml'), 'name = "Default"\nshow_usage_summary = false\n');
  assert.match((await report('history')).reportError, /Could not read recorded usage/);
  const path = join(dir, 'history.json');
  await writeFile(path, '{"entries":[]}');
  assert.deepEqual(await report('history'), {generatedAt: null, showSummary: false, providers: [], reportError: null});
  await writeFile(path, JSON.stringify({generatedAt: newer + 99_999, entries: seedHistory}));
  assertHistory(await report('history'), newer, newer + 1_000);

  const live = join(dir, 'live.json');
  await writeFile(live, JSON.stringify({generatedAt: newer, reports: [{
    provider: 'anthropic', fetchedAt: old, metadata: {email: 'alice@example.test', credentialId: 420, token: 'not-for-display'},
    limits: [{label: '5 Hour', window: {id: '5h', resetsAt: newer}, amount: {used: 75, limit: 100}}],
    resetCredits: {availableCount: 2, redeemableCount: 1},
  }]}));
  const reportLive = await report('live');
  assert.equal(reportLive.reportError, null);
  const account = reportLive.providers.find(provider => provider.id === 'anthropic').accounts[0];
  assert.deepEqual(account.limits[0], {label: '5 Hour', window: '5h', fraction: 0.75, reportedAt: old, resetsAt: newer});
  assert.equal(account.resetTarget, null);
  assert.equal(account.resetUnavailable, 'refresh-required');
  const codex = reportLive.providers.find(provider => provider.id === 'native:codex');
  assert.equal(codex.accounts[0].status, 'signed-in');
  assert.deepEqual(codex.accounts[0].limits, []);

  const fresh = {generatedAt: Date.now(), reports: [{
    provider: 'anthropic', fetchedAt: Date.now(), metadata: {email: 'alice@example.test', credentialId: 420},
    limits: [], resetCredits: {availableCount: 2, redeemableCount: 1},
  }]};
  await writeFile(live, JSON.stringify(fresh));
  const current = (await report('live')).providers.find(provider => provider.id === 'anthropic').accounts[0];
  assert.equal(current.resetTarget, 'anthropic/420');
  assert.ok(current.resetExpiresAt > Date.now());
  fresh.reports[0].metadata.credentialId = 'not-an-id';
  await writeFile(live, JSON.stringify(fresh));
  const invalid = (await report('live')).providers.find(provider => provider.id === 'anthropic').accounts[0];
  assert.equal(invalid.resetTarget, null);
  assert.equal(invalid.resetUnavailable, 'invalid-credential');
  assert.ok(!JSON.stringify(invalid).includes('not-an-id'));
  fresh.reports[0].metadata.credentialId = 420;
  delete fresh.reports[0].fetchedAt;
  await writeFile(live, JSON.stringify(fresh));
  const generated = (await report('live')).providers.find(provider => provider.id === 'anthropic').accounts[0];
  assert.equal(generated.resetTarget, 'anthropic/420', 'generatedAt can date a report without fetchedAt');
  delete fresh.generatedAt;
  await writeFile(live, JSON.stringify(fresh));
  const undated = (await report('live')).providers.find(provider => provider.id === 'anthropic').accounts[0];
  assert.equal(undated.resetTarget, null);
  assert.equal(undated.resetUnavailable, 'refresh-required');

  await writeFile(live, 'invalid-possible-secret');
  const failed = await report('live');
  assert.match(failed.reportError, /invalid JSON/);
  assert.ok(!JSON.stringify(failed).includes('invalid-possible-secret'));
  assert.deepEqual(failed.providers.find(provider => provider.id === 'native:codex').accounts[0].limits, []);
});

test('native usage reads real SQLite windows through the installed OMP history CLI', {skip: !realOmp && 'set OMGUI_TEST_OMP to an OMP executable with usage history support'}, async t => {
  const {dir, agent, env, useExecutable, report} = await workspace(t);
  const omp = resolve(realOmp);
  await useExecutable(omp);
  // Let OMP create its native schema in the isolated, credential-free agent directory.
  await run(omp, ['usage', '--history', '--days', '1', '--json'], {cwd: dir, env, timeout: 10_000});
  const db = new DatabaseSync(join(agent, 'agent.db'));
  const recordedAt = Date.now() - 30_000;
  const resetsAt = recordedAt + 60_000;
  try {
    const insert = db.prepare('INSERT INTO usage_history (recorded_at, provider, account_key, email, limit_id, label, window_label, used_fraction, resets_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)');
    for (const entry of seedHistory) {
      const at = entry.recordedAt === newer ? recordedAt : recordedAt - 3_600_000;
      insert.run(at, entry.provider, entry.accountKey, entry.email ?? null, entry.limitId, entry.label,
        entry.windowLabel, entry.usedFraction ?? null, entry.resetsAt ? resetsAt : null);
    }
  } finally {
    db.close();
  }
  assertHistory(await report('history'), recordedAt, resetsAt);
});
