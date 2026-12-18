import assert from 'node:assert/strict';
import {mkdir, readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {appData} from '../../../../tooling/driver/isolation.mjs';
import {ready, tileUI} from '../../../../tooling/driver/ui.mjs';
import {composerFixture} from '../../composer/verify/api.ts';
import {exerciseApprovalScope, seedApprovalScope} from './approval-scope.mjs';

export function before({nativeTheme}) {
  nativeTheme.themeSource = process.argv.includes('--dark') ? 'dark' : 'light';
}

export const seed = seedApprovalScope;

export async function verify({fixture, journal, open, env, root}) {
  await fixture('omp', composerFixture);
  const data = appData(env);
  const agent = join(root, 'omp-agent');
  env.PI_CODING_AGENT_DIR = agent;
  await Promise.all([mkdir(data), mkdir(agent)]);
  await writeFile(join(agent, 'config.yml'), 'modelRoles:\n  default: example/reasoner:low\n');
  const config = join(data, 'config.toml');
  await writeFile(config, 'version = 1\n[network.discovery]\nmdns = false\ntailscale = false\n[interop]\nenabled = false\n' +
    '[harness]\ndefault = "omp"\n[harness.approval_modes.omp]\nmode = "always-ask"\n');
  await journal();
  await open({timeout: 20_000});
  const saved = await readFile(config, 'utf8');
  const defaultMode = /(^\[harness\.approval_modes\.omp\]\r?\n(?:(?!\[)[^\n]*\n)*?mode\s*=\s*)"always-ask"/m;
  assert.match(saved, defaultMode, 'The composer must not change the saved OMP default');
  await writeFile(config, saved.replace(defaultMode, '$1"write"'));
  await open({flags: ['--approval-scope-relaunch'], timeout: 20_000});
  const requests = (await readFile(join(root, 'composer-rpc.jsonl'), 'utf8')).trim().split('\n').map(line => JSON.parse(line));
  assert.ok(requests.every(frame => frame.type !== 'prompt'), 'Changing permissions and visiting saved chats must not send a prompt');
}

export async function run({window}) {
  const contents = await ready(window);
  return exerciseApprovalScope(contents, tileUI, process.argv.includes('--approval-scope-relaunch'));
}
