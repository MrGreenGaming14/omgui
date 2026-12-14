import assert from 'node:assert/strict';
import {test} from 'node:test';
import {MAX_RULE_BYTES, preferencesRequests as requests} from './preferences';

const project = '4af7b6ba-ae04-42a9-8a0d-066a3d190e93';
const rule = {kind: 'rules', scope: 'project', name: 'review.md'};

test('configuration IPC uses a host-issued project grant and scoped file IDs, not filesystem paths', () => {
  assert.throws(() => requests.preferencesDocuments.parse(['/home/user/project', 'rules']), /project selection/);
  for (const name of ['../private.md', '/private.md', '..\\private.md', 'C:private.md', 'NUL.md', 'x.md\0']) {
    assert.throws(() => requests.preferencesReadDocument.parse([project, {...rule, name}]), /document name/);
  }
  assert.throws(() => requests.preferencesReadDocument.parse([project,
    {kind: 'instructions', scope: 'global', name: 'AGENTS.md'}]), /document name/);
  assert.throws(() => requests.preferencesEditRule.parse([project,
    {key: {kind: 'agents', scope: 'project', name: 'review.md'}, revision: null, text: '# Agent'}]), /Only rules/);
  assert.deepEqual(requests.preferencesReadDocument.parse([project, {...rule, path: '/ignored'}]), [project, rule]);
});

test('rule edits reject oversized UTF-8 text and invalid delete revisions', () => {
  const edit = {key: rule, revision: null, text: 'é'.repeat(MAX_RULE_BYTES / 2 + 1)};
  assert.throws(() => requests.preferencesEditRule.parse([project, edit]), /256 KiB/);
  assert.throws(() => requests.preferencesEditRule.parse([project, {...edit, text: null}]), /no saved rule/);
  assert.throws(() => requests.preferencesEditRule.parse([project, {...edit, revision: '-1', text: null}]), /revision/);
  const deletion = {key: rule, revision: 'a'.repeat(64), text: null};
  assert.deepEqual(requests.preferencesEditRule.parse([project, deletion]), [project, deletion]);
});

test('role observations accept only a digest or an unconditional read', () => {
  const parse = requests.preferencesModelRoles.parse;
  assert.deepEqual(parse([null]), [null]);
  for (const revision of ['config.yml', 'a'.repeat(63), 'x'.repeat(64)]) {
    assert.throws(() => parse([revision]), /model role revision/);
  }
});

test('role edits require the opaque config target and cannot supply a path instead', () => {
  const selectors = {candidates: [], fallbacks: ['test/a']};
  const edit = {role: 'RESEARCH', before: selectors, after: {...selectors, fallbacks: ['test/b']}};
  const parse = requests.preferencesEditModelRole.parse;
  for (const target of [undefined, 'config.yml', '0'.repeat(63), 'x'.repeat(64)]) {
    assert.throws(() => parse([{...edit, target}]), /model role target/);
  }
  const bound = {...edit, target: 'a'.repeat(64)};
  assert.deepEqual(parse([{...bound, path: 'other.yml'}]), [bound]);
});

test('settings IPC validates line length, 80–200% text size in 10% steps, and discrete edits', () => {
  const parse = requests.preferencesEditSetting.parse;
  for (const [kind, valid, invalid] of [
    ['chatLineLength', [20, 480, null], [19, 481, 64.5, NaN, '64']],
    ['chatTextSize', [80, 110, 200], [70, 85, 210, Infinity, '100', null]],
  ] as const) {
    for (const value of valid) assert.deepEqual(parse([{kind, value}]), [{kind, value}]);
    for (const value of invalid) assert.throws(() => parse([{kind, value}]), /preference change/);
  }
  assert.throws(() => parse([{kind: 'colorScheme', value: 'sepia'}]), /preference change/);
  assert.throws(() => parse([{profile: 'default', harness: {default: 'codex'}}]), /preference change/);
  assert.deepEqual(parse([{kind: 'chatLineLength', value: null, profile: 'ignored'}]),
    [{kind: 'chatLineLength', value: null}]);
});

test('composer glow IPC accepts only complete choices and three RGB hex colors', () => {
  const parse = (value: unknown) => requests.preferencesEditSetting.parse([{kind: 'composerGlow', value}]);
  const glow = {enabled: true, working: false, voice: true, waiting: true, palette: 'custom',
    colors: ['#aB0011', '#ffffff', '#234567'], source: 'both'};
  for (const value of [glow, {...glow, palette: 'lime', source: 'microphone'},
    {...glow, palette: 'sunset', source: 'speech'}, {...glow, palette: 'white'}]) {
    assert.deepEqual(parse(value), [{kind: 'composerGlow', value}]);
  }
  for (const invalid of [{enabled: 1}, {working: 'yes'}, {voice: null}, {waiting: undefined}, {palette: 'red'},
    {source: 'mic'}, {colors: glow.colors.slice(1)}, {colors: [...glow.colors, '#123456']}, {colors: Array(3)},
    ...['#fff', '#abcdef80', '112233', '#12345g', 'var(--x)', 123456].map(color => ({colors: ['#ffffff', color, '#000000']}))]) {
    assert.throws(() => parse({...glow, ...invalid}), /preference change/);
  }
});

test('busy message settings accept only Queue and Steer', () => {
  for (const value of ['queue', 'steer']) {
    const edit = {kind: 'busyMessageMode', value};
    assert.deepEqual(requests.preferencesEditSetting.parse([edit]), [edit]);
  }
  for (const value of ['all', 'send', null]) {
    assert.throws(() => requests.preferencesEditSetting.parse([{kind: 'busyMessageMode', value}]), /preference change/);
  }
});

test('caller opt-in requires a supported harness and a boolean, without target or injection fields', () => {
  const parse = requests.preferencesEditSetting.parse;
  const edit = {kind: 'interopCallerMode', harness: 'codex', value: true};
  for (const valid of [edit, {...edit, harness: 'antigravity', value: false}, {...edit, harness: 'claude-code'}]) {
    assert.deepEqual(parse([valid]), [valid]);
  }
  for (const invalid of [{value: 'mode'}, {value: null}, {harness: 'omp'}, {harness: '../codex'}, {injection: false}, {target: true}]) {
    assert.throws(() => parse([{...edit, ...invalid}]), /preference change/);
  }
});

test('delegation limits use exact TOML integers and reject malformed edits', () => {
  const value = {depth: '0', children: '0008', live: '9223372036854775807'};
  const edit = {kind: 'interopLimits', value};
  assert.deepEqual(requests.preferencesEditSetting.parse([edit]), [{...edit, value: {...value, children: '8'}}]);
  for (const children of ['-1', '1e2', '', '8.5', '9223372036854775808', 2]) {
    assert.throws(() => requests.preferencesEditSetting.parse([{...edit, value: {...value, children}}]), /preference change/);
  }
  assert.throws(() => requests.preferencesEditSetting.parse([
    {kind: 'interopHarness', harness: 'omp', value: false, injection: 'false'},
  ]), /preference change/);
});
