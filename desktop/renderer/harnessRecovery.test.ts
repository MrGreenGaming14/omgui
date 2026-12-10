import assert from 'node:assert/strict';
import {test} from 'node:test';
import {harnessConfigLocation, harnessRecovery} from './harnessRecovery';

const readyOmp = {id: 'omp', unavailableReason: null};
const incompatibleOmp2 = {id: 'omp2', unavailableReason: "/bin/omp: doesn't stream omp2's DOM: Unknown command: set_dom_subscription"};

test('executable recovery names the actual OMGUI override and keeps the useful detection failure', () => {
  const recovery = harnessRecovery([
    {id: 'claude-code', unavailableReason: '`claude` not found'},
    {id: 'codex', unavailableReason: '`codex` not found'},
    {id: 'omp', unavailableReason: '`/example/old-omp` not found'},
    {id: 'antigravity', unavailableReason: 'agy: Could not start antigravity (spawn): the executable was not found. Install it or select its executable in Harness settings.'},
  ]);
  assert.equal(recovery.get('claude-code')?.executableKey, 'claude-code');
  assert.match(recovery.get('claude-code')!.action, /Claude Code.*claude.*PATH/);
  assert.equal(recovery.get('codex')?.executableKey, 'codex');
  assert.match(recovery.get('codex')!.action, /Codex.*codex.*PATH/);
  assert.match(recovery.get('omp')!.reason, /old-omp/);
  assert.match(recovery.get('antigravity')!.reason, /spawn.*executable was not found/);
  assert.doesNotMatch(recovery.get('antigravity')!.reason, /Harness settings/);
  assert.equal(recovery.get('antigravity')?.executableKey, 'antigravity');
});

test('unsupported Claude Code keeps its update advice without pointing at absent settings', () => {
  const reason = 'This Claude Code version is unsupported. Run claude update or select a newer executable in Harness settings.';
  assert.equal(harnessRecovery([{id: 'claude-code', unavailableReason: reason}]).get('claude-code')?.reason,
    'This Claude Code version is unsupported. Run claude update.');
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
