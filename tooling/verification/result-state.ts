import {spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, readlinkSync, renameSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import type {Result} from './run.ts';

export type Timing = Pick<Result, 'tier' | 'platform' | 'file' | 'durationMs' | 'executed' | 'batch' | 'tests'>;

interface Entry {
  result: Result;
  input: string | null;
  workspace?: string;
}

function digest(content: string | Buffer) {
  return createHash('sha256').update(content).digest('hex');
}

function directory(root: string) {
  return join(tmpdir(), `omgui-verification-v1-${process.getuid?.() ?? 'user'}`, digest(resolve(root)));
}

function missing(error: unknown) {
  return (error as NodeJS.ErrnoException).code === 'ENOENT';
}

export function fingerprint(path: string) {
  try {
    return digest(readFileSync(path));
  } catch (error) {
    if (missing(error)) return null;
    throw error;
  }
}

export function workspaceFingerprint(root: string) {
  const git = (...args: string[]) => spawnSync('git', args, {cwd: root, encoding: 'utf8', maxBuffer: 8 * 1024 * 1024});
  const head = git('rev-parse', '--verify', 'HEAD');
  if (head.status !== 0) return undefined;
  function paths(...args: string[]) {
    const subprocess = git(...args);
    if (subprocess.error) throw subprocess.error;
    if (subprocess.status !== 0) throw new Error(subprocess.stderr.trim() || `git ${args[0]} failed`);
    return subprocess.stdout;
  }
  const modified = paths('diff', '--no-ext-diff', '--no-renames', '--name-only', '-z', 'HEAD', '--');
  const added = paths('ls-files', '--others', '--exclude-standard', '-z', '--', 'desktop', 'tooling', 'crates', '.github');
  const hash = createHash('sha256').update(head.stdout.trim());
  for (const file of [...new Set((modified + added).split('\0'))].sort()) {
    if (!file) continue;
    hash.update('\0').update(file).update('\0');
    const path = join(root, file);
    try {
      const stat = lstatSync(path);
      hash.update(String(stat.mode)).update('\0');
      if (stat.isSymbolicLink()) hash.update(readlinkSync(path));
      else if (stat.isFile()) hash.update(fingerprint(path) ?? '');
    } catch (error) {
      if (!missing(error)) throw error;
    }
  }
  return hash.digest('hex');
}

export function openHistory(root: string) {
  const path = directory(root);
  const workspace = workspaceFingerprint(root);
  mkdirSync(path, {recursive: true, mode: 0o700});
  const pending = mkdtempSync(join(path, '.run-'));
  return {
    save(result: Result, input: string | null) {
      const file = `${digest(result.id)}.json`;
      const temporary = join(pending, file);
      const entry: Entry = {result, input, workspace};
      writeFileSync(temporary, JSON.stringify(entry), {mode: 0o600});
      renameSync(temporary, join(path, file));
    },
    close() {
      rmSync(pending, {recursive: true, force: true});
    },
  };
}

export function timings(root: string): Record<string, Timing> {
  const path = process.env.OMGUI_TIMINGS;
  if (!path) return history(root, false);
  try {
    const data = JSON.parse(readFileSync(path, 'utf8'));
    if (data && typeof data === 'object' && !Array.isArray(data) &&
        Object.values(data).every(row => row && typeof row === 'object')) return data;
  } catch (error) {
    if (!missing(error) && !(error instanceof SyntaxError)) throw error;
  }
  return Object.create(null);
}

export function saveTimings(previous: Record<string, Timing>, results: Result[]) {
  const path = process.env.OMGUI_TIMINGS;
  if (!path) return;
  for (const {id, tier, platform, file, durationMs, executed, batch, status} of results) {
    if (status === 'passed') previous[id] = {tier, platform, file, durationMs, executed, batch};
  }
  writeFileSync(path, JSON.stringify(previous));
}

export function readHistory(root: string) {
  return history(root, true);
}

function history(root: string, freshness: boolean): Record<string, Result> {
  const history: Record<string, Result> = Object.create(null);
  const path = directory(root);
  let files;
  try {
    files = readdirSync(path).filter(name => /^[a-f0-9]{64}\.json$/.test(name));
  } catch (error) {
    if (missing(error)) return history;
    throw error;
  }
  if (!files.length) return history;
  const workspace = freshness ? workspaceFingerprint(root) : undefined;
  const inputs = new Map<string, string | null>();
  for (const file of files) {
    const {result, input, workspace: original}: Entry = JSON.parse(readFileSync(join(path, file), 'utf8'));
    result.stale = result.platform !== process.platform || original !== workspace;
    if (freshness && !result.stale) {
      if (!inputs.has(result.file)) inputs.set(result.file, fingerprint(join(root, result.file)));
      result.stale = input !== inputs.get(result.file);
    }
    history[result.id] = result;
  }
  return history;
}
