import {execFileSync} from 'node:child_process';
import {mkdtempSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';

export function prove(root: string, base: string, head: string) {
  function run(file: string, args: string[], input?: string) {
    return execFileSync(file, args, {cwd: root, input, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024});
  }
  const rev = (ref: string) => run('git', ['rev-parse', '--verify', '--end-of-options', `${ref}^{commit}`]).trim();
  const from = !base || /^0+$/.test(base) ? '' : /^[0-9a-f]{40}$/.test(base) ? base : rev(base);
  const to = rev(head);
  const dir = mkdtempSync(join(tmpdir(), 'omgui-proof-'));
  try {
    const certificate = join(dir, 'graph.json');
    const args = ['.github/ci/ci-scope.py', from, to, '--certificate', certificate];
    if (!process.env.GITHUB_EVENT_NAME) args.push('--pr');
    const python = process.platform === 'win32' ? 'python' : 'python3';
    const plan = run(python, args);
    const lean = (file: string, ...args: string[]) => run('lean', ['-DwarningAsError=true', '--run', `.github/ci/${file}.lean`, ...args]);
    const classification = lean('Classification', certificate).trim();
    const scheduler = run(python, ['.github/ci/ci_electron.py', '--check-coverage'], lean('Coverage')).trim();
    return {base: from, head: to, classification, scheduler, plan};
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
}
