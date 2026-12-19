import assert from 'node:assert/strict';
import {test} from 'node:test';
import {harnessRecovery} from './harnessRecovery';
import {harnessConfigLocation} from './platform';

const readyOmp = {id: 'omp', unavailableReason: null};
const incompatibleOmp2 = {id: 'omp2', unavailableReason: "/bin/omp: doesn't stream omp2's DOM: Unknown command: set_dom_subscription"};

test('executable recovery names the actual OMGUI override and keeps the useful detection failure', () => {
  const recovery = harnessRecovery([
    {id: 'claude-code', unavailableReason: '`claude` not found'},
    {id: 'codex', unavailableReason: '`codex` not found'},
    {id: 'omp', unavailableReason: '`/example/old-omp` not found'},
    {id: 'antigravity', unavailableReason: 'agy: Could not start antigravity (spawn): the executable was not found.'},
  ]);
  assert.equal(recovery.get('claude-code')?.executableKey, 'claude-code');
  assert.match(recovery.get('claude-code')!.action, /Claude Code.*claude.*PATH/);
  assert.equal(recovery.get('codex')?.executableKey, 'codex');
  assert.match(recovery.get('codex')!.action, /Codex.*codex.*PATH/);
  assert.match(recovery.get('omp')!.reason, /old-omp/);
  assert.match(recovery.get('antigravity')!.reason, /spawn.*executable was not found/);
  assert.match(recovery.get('antigravity')!.action, /agy.*config\.toml/);
  assert.equal(recovery.get('antigravity')?.executableKey, 'antigravity');
});

test('omp2 only recommends ordinary omp for an incompatible build when omp is listed as ready', () => {
  for (const choices of [[incompatibleOmp2], [incompatibleOmp2, {id: 'omp', unavailableReason: '`omp` not found'}]]) {
    const row = harnessRecovery(choices).get('omp2')!;
    assert.match(row.reason, /Unknown command: set_dom_subscription/);
    assert.match(row.action, /DOM streaming/);
    assert.doesNotMatch(row.action, /Choose regular omp/);
  }
  const recovery = harnessRecovery([incompatibleOmp2, readyOmp]);
  assert.equal(recovery.has('omp'), false);
  assert.equal(recovery.get('omp2')?.executableKey, 'omp2');
  assert.match(recovery.get('omp2')!.action, /Choose regular omp/);
  assert.doesNotMatch(harnessRecovery([{id: 'omp2', unavailableReason: '`omp` not found'}, readyOmp]).get('omp2')!.action, /Choose regular omp/);
});

test('deferred harness rows stay out of recovery until explicitly probed', () => {
  const deferredOmp2 = {id: 'omp2', unavailableReason: null, deferred: true as const};
  assert.equal(harnessRecovery([deferredOmp2, readyOmp]).size, 0);
  const incompatible = harnessRecovery([incompatibleOmp2, {id: 'omp', unavailableReason: null, deferred: true as const}]);
  assert.doesNotMatch(incompatible.get('omp2')!.action, /Choose regular omp/);
  assert.match(harnessRecovery([{id: 'omp2', unavailableReason: '`omp2` not found'}]).get('omp2')!.reason, /not found/);
});

test('the OpenCode HTTP harness needs its server, not an executable override', () => {
  const recovery = harnessRecovery([
    {id: 'opencode', unavailableReason: 'the server at http://127.0.0.1:4096 answered HTTP 404'},
    {id: 'acp', unavailableReason: 'no ACP agent on PATH (looked for opencode, gemini)'},
  ]);
  assert.equal(recovery.get('opencode')?.executableKey, undefined);
  assert.match(recovery.get('opencode')!.action, /opencode serve/);
  assert.equal(recovery.get('acp')?.executableKey, 'acp');
  assert.match(recovery.get('acp')!.action, /OpenCode or Gemini/);
});

test('config guidance uses Electron’s XDG and home data locations on both path families', () => {
  for (const platform of ['Linux x86_64', 'MacIntel']) {
    assert.match(harnessConfigLocation(platform), /\$XDG_DATA_HOME\/omgui\/config\.toml.*~\/\.local\/share\/omgui\/config\.toml/);
  }
  assert.match(harnessConfigLocation('Win32'), /%XDG_DATA_HOME%\\omgui\\config\.toml.*\.local\\share\\omgui\\config\.toml.*user profile.*APPDATA/);
});
