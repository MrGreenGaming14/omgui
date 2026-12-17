import assert from 'node:assert/strict';
import {execFileSync, spawnSync} from 'node:child_process';
import {mkdirSync, mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import type {TestContext} from 'node:test';
import {fileURLToPath} from 'node:url';

export function check(root: string, cert: unknown, failure?: RegExp, final = false) {
  const proof = fileURLToPath(new URL('../../.github/ci/Coverage.lean', import.meta.url));
  const path = join(root, 'coverage.json');
  writeFileSync(path, JSON.stringify(cert));
  const result = spawnSync('lean', ['--run', proof, ...final ? [] : ['--plan'], path], {encoding: 'utf8'});
  assert.equal(result.status, failure ? 1 : 0, result.stderr + result.stdout);
  if (failure) assert.match(result.stderr, failure);
}

export function repository(t: TestContext, initial: Record<string, string>) {
  const root = mkdtempSync(join(tmpdir(), 'omgui-plan-test-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  function git(...args: string[]) {
    return execFileSync('git', ['-c', 'user.name=Planner test', '-c', 'user.email=plan@example.test', '-c', 'commit.gpgsign=false', ...args], {
      cwd: root, encoding: 'utf8',
    }).trim();
  }
  git('init', '--quiet', '--initial-branch=main', '--template=');
  function commit(files: Record<string, string | null>) {
    for (const [file, text] of Object.entries(files)) {
      const path = join(root, file);
      if (text === null) rmSync(path);
      else {
        mkdirSync(dirname(path), {recursive: true});
        writeFileSync(path, text);
      }
    }
    git('add', '--all');
    git('commit', '--quiet', '-m', 'Fixture');
    return git('rev-parse', 'HEAD');
  }
  return {root, base: commit(initial), commit};
}
