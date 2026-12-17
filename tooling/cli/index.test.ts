import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {main} from './index.ts';

const launcher = fileURLToPath(new URL('../omgui-dev.mjs', import.meta.url));

test('verify --files selects repo-relative tests with either path separator', async t => {
  const root = mkdtempSync(join(tmpdir(), 'omgui-files-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  mkdirSync(join(root, 'desktop/app'), {recursive: true});
  const files = ['desktop/app/a.test.ts', 'desktop/app/b.test.ts'];
  for (const file of files) writeFileSync(join(root, file), '');
  const plan = await main(root, ['verify', '--plan', '--files', './desktop/app/a.test.ts', '.\\desktop\\app\\b.test.ts']);
  assert.ok(plan && typeof plan === 'object' && 'checks' in plan && Array.isArray(plan.checks));
  assert.deepEqual(plan.checks.map((check: {file: string}) => check.file), files);
});

test('history validates its own options with --json before or after the command', () => {
  for (const args of [['--json', 'history'], ['history', '--json']]) {
    const result = spawnSync(process.execPath, [launcher, ...args, '--limit', '0'], {encoding: 'utf8'});
    assert.equal(result.status, 1);
    assert.match(result.stderr, /--limit must be an integer from 1 to 100/);
  }
});

test('launcher preserves child exit status and delivers targeted terminal signals', t => {
  const root = mkdtempSync(join(tmpdir(), 'omgui-signals-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  mkdirSync(join(root, 'tooling/doctor'), {recursive: true});
  copyFileSync(launcher, join(root, 'tooling/omgui-dev.mjs'));
  writeFileSync(join(root, 'tty.mjs'), `Object.defineProperty(process.stdin, 'isTTY', {value: true});`);
  writeFileSync(join(root, 'tooling/doctor/cli.ts'), `
    const signal = process.argv[2];
    if (signal) {
      process.once(signal, () => process.exit(42));
      setTimeout(() => process.exit(1), 3000);
      process.kill(process.ppid, signal);
    } else process.exit(42);
  `);
  const signals = process.platform === 'win32' ? [] : ['SIGINT', 'SIGHUP'];
  for (const signal of ['', ...signals]) {
    const result = spawnSync(process.execPath, ['--import', './tty.mjs', 'tooling/omgui-dev.mjs', 'doctor', signal], {
      cwd: root, encoding: 'utf8', timeout: 10000,
    });
    assert.equal(result.status, 42, `${signal}: ${result.stderr}`);
  }
});
