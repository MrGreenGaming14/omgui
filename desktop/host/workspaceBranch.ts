import {execFile} from 'node:child_process';
import {isAbsolute} from 'node:path';
import {promisify} from 'node:util';

const git = promisify(execFile);

// This is display metadata for the host-projected session directory, never a renderer-supplied path.
// Coalesce rapid transcript reads and bound memory when switching between workspaces.
let last: {cwd: string; until: number; branch: Promise<string | undefined>} | undefined;
export function workspaceBranch(cwd: string): Promise<string | undefined> {
  if (!isAbsolute(cwd)) return Promise.resolve(undefined);
  const now = Date.now();
  if (last?.cwd === cwd && now < last.until) return last.branch;
  const branch = git('git', ['symbolic-ref', '--quiet', '--short', 'HEAD'], {cwd, timeout: 1000, maxBuffer: 8192, windowsHide: true})
    .then(({stdout}) => stdout.trim() || undefined, () => undefined);
  last = {cwd, until: now + 30_000, branch};
  return branch;
}
