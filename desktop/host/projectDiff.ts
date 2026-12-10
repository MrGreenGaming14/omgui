import {execFile} from 'node:child_process';
import {close, constants} from 'node:fs';
import {access, copyFile, mkdir, mkdtemp, open, opendir, realpath, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {delimiter, isAbsolute, join, relative, sep} from 'node:path';
import {promisify} from 'node:util';
import type {ProjectDiff, ProjectDiffFile} from '../shared/projectDiff';

interface DiffProjectRoot {
  open(segments: string[], directory: boolean): number | null;
  close(): void;
}

export interface DiffProjectFs {
  openDiffProjectRoot(root: string): DiffProjectRoot;
  linkDiffProjectFile(fd: number, target: string): boolean;
}

const release = promisify(close);

function sourceTree(native: DiffProjectFs, root: DiffProjectRoot) {
  async function usingEntry<T>(path: string, directory: boolean, read: (fd: number) => Promise<T>) {
    const fd = root.open(path ? path.split('/') : [], directory);
    if (fd == null) return;
    try {
      return await read(fd);
    } finally {
      await release(fd);
    }
  }
  return {
    directory(path: string) {
      return usingEntry(path, true, async () => true);
    },
    async *entries(path: string, budget: SnapshotBudget) {
      const fd = root.open(path ? path.split('/') : [], true);
      if (fd == null) return;
      try {
        const directory = await opendir(`/proc/self/fd/${fd}`);
        for await (const item of directory) {
          if (++budget.visited > 100_000 || Date.now() >= budget.deadline) {
            throw new Error('This project exceeds the diff viewer’s traversal limit.');
          }
          yield item;
        }
      } finally {
        await release(fd);
      }
    },
    read(path: string, limit: number) {
      return usingEntry(path, false, fd => readMetadata(fd, limit));
    },
    snapshot(path: string, target: string, budget: SnapshotBudget) {
      return usingEntry(path, false, fd => snapshotFile(native, fd, target, budget));
    },
  };
}

type SourceTree = ReturnType<typeof sourceTree>;
async function readMetadata(fd: number, limit: number) {
  const file = await open(`/proc/self/fd/${fd}`, constants.O_RDONLY | constants.O_NONBLOCK);
  try {
    const opened = await file.stat();
    if (opened.size > limit) throw new Error('Git metadata is too large to inspect.');
    const bytes = Buffer.alloc(opened.size);
    const {bytesRead} = await file.read(bytes, 0, bytes.length, 0);
    return bytes.subarray(0, bytesRead);
  } finally {
    await file.close();
  }
}

type SnapshotBudget = {files: number; copied: number; visited: number; deadline: number};
type Git = (args: string[], input?: Buffer, allowNoMatches?: boolean) => Promise<string>;

async function snapshotFile(native: DiffProjectFs, fd: number, target: string, budget: SnapshotBudget) {
  if (++budget.files > 100_000) throw new Error('This repository exceeds the diff viewer’s file limit.');
  if (native.linkDiffProjectFile(fd, target)) return;
  const file = await open(`/proc/self/fd/${fd}`, constants.O_RDONLY | constants.O_NONBLOCK);
  try {
    budget.copied += (await file.stat()).size;
    if (budget.copied > 256 * 1024 * 1024) throw new Error('This repository exceeds the cross-filesystem diff snapshot limit.');
    await copyFile(`/proc/self/fd/${file.fd}`, target, constants.COPYFILE_FICLONE | constants.COPYFILE_EXCL);
  } finally {
    await file.close();
  }
}

// The private Git directory deliberately has no hooks, alternates, config includes,
// worktree pointers, promisor remotes, commit replacements, or submodule metadata.
// Immutable object files can be linked without copying the history of the repo.
async function snapshotObjects(source: SourceTree, target: string, budget: SnapshotBudget) {
  await mkdir(target);
  if (!await source.directory('.git/objects')) throw new Error('Git object database is missing.');
  for await (const {name} of source.entries('.git/objects', budget)) {
    const isPack = name === 'pack';
    if (!isPack && !/^[0-9a-f]{2}$/.test(name)) continue;
    const from = `.git/objects/${name}`;
    const to = join(target, name);
    await mkdir(to);
    for await (const {name: entry} of source.entries(from, budget)) {
      if (isPack ? !/^pack-[0-9a-f]{40,64}\.(?:pack|idx)$/.test(entry) : !/^(?:[0-9a-f]{38}|[0-9a-f]{62})$/.test(entry)) continue;
      await source.snapshot(`${from}/${entry}`, join(to, entry), budget);
    }
  }
}

async function localGit(scratch: string, root: string, worktree: string): Promise<Git> {
  const path = process.env.PATH ?? '';
  let executable: string | undefined;
  for (const entry of path.split(delimiter)) {
    if (!isAbsolute(entry)) continue;
    const candidate = await realpath(join(entry, process.platform === 'win32' ? 'git.exe' : 'git')).catch(() => undefined);
    if (!candidate) continue;
    const rel = relative(root, candidate);
    if (!(isAbsolute(rel) || rel === '..' || rel.startsWith(`..${sep}`))) continue;
    if (await access(candidate, constants.X_OK).then(() => true, () => false)) {
      executable = candidate;
      break;
    }
  }
  if (!executable) throw new Error('Git is not installed or is not on the app’s PATH.');
  const env = {
    PATH: path, LC_ALL: 'C', HOME: scratch, XDG_CONFIG_HOME: scratch,
    SystemRoot: process.env.SystemRoot, WINDIR: process.env.WINDIR,
    GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: join(scratch, 'no-config'),
    GIT_ATTR_NOSYSTEM: '1', GIT_OPTIONAL_LOCKS: '0', GIT_TERMINAL_PROMPT: '0',
    GIT_NO_LAZY_FETCH: '1', GIT_NO_REPLACE_OBJECTS: '1',
  };
  return (args: string[], input?: Buffer, allowNoMatches = false) => new Promise<string>((resolve, reject) => {
    const git = execFile(executable, ['--no-pager', `--git-dir=${scratch}`, `--work-tree=${worktree}`, ...args], {
      cwd: worktree, env, timeout: 15_000, maxBuffer: 4 * 1024 * 1024, windowsHide: true,
    }, (error, stdout) => {
      if (!error || (allowNoMatches && error.code === 1)) resolve(stdout);
      else if (error.code === 'ENOENT') reject(new Error('Git is not installed or is not on the app’s PATH.'));
      else if (error.killed || error.code === 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER') reject(new Error('The Git diff exceeded the time or output limit.'));
      else reject(error);
    });
    git.stdin?.on('error', () => {});
    git.stdin?.end(input);
  });
}

// Git only sees the snapshot, so it cannot probe an embedded project’s
// gitfile or use project-controlled submodule metadata to find another repo.
async function snapshotWorktree(source: SourceTree, worktree: string, git: Git, budget: SnapshotBudget) {
  const entries = await git(['ls-files', '--stage', '-z']);
  const tracked = new Map<string, boolean>();
  const ancestors = new Set<string>();
  for (const entry of entries.split('\0')) {
    if (!entry) continue;
    const name = entry.slice(entry.indexOf('\t') + 1);
    tracked.set(name, entry.startsWith('160000 '));
    for (let slash = name.lastIndexOf('/'); slash > 0; slash = name.lastIndexOf('/', slash - 1)) {
      ancestors.add(name.slice(0, slash));
    }
  }

  let level = [''];
  const untracked: ProjectDiffFile[] = [];
  while (level.length) {
    const candidates: {path: string; directory: boolean}[] = [];
    for (const dir of level) {
      for await (const item of source.entries(dir, budget)) {
        if (item.name.toLowerCase() === '.git') continue;
        const path = dir ? `${dir}/${item.name}` : item.name;
        const destination = join(worktree, path);
        if (item.isDirectory()) {
          // A directory replacing a regular file is still a deletion in Git.
          if (!tracked.get(path)) candidates.push({path, directory: true});
        } else if (tracked.has(path) || item.name === '.gitattributes' || item.name === '.gitignore') {
          if (item.isFile()) await source.snapshot(path, destination, budget);
          else if (item.isSymbolicLink() && tracked.has(path)) throw new Error('The diff viewer cannot mirror a tracked symbolic link.');
        }
        if (!item.isDirectory() && !tracked.has(path) && (item.isFile() || item.isSymbolicLink())) {
          candidates.push({path, directory: false});
        }
      }
    }
    if (!candidates.length) break;
    // Prefix filenames so a leading colon cannot introduce Git pathspec magic.
    const names = candidates.map(item => `./${item.path}${item.directory ? '/' : ''}`);
    const output = await git(['check-ignore', '--no-index', '-z', '--stdin'], Buffer.from(`${names.join('\0')}\0`), true);
    const ignored = new Set(output.split('\0'));
    level = [];
    for (let i = 0; i < candidates.length; i++) {
      const {path, directory: isDir} = candidates[i];
      if (ignored.has(names[i]) && !(isDir && ancestors.has(path))) continue;
      if (isDir) {
        await mkdir(join(worktree, path));
        level.push(path);
      } else {
        untracked.push({path, untracked: true});
      }
    }
  }
  return untracked;
}

const objectId = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
const refName = /^refs\/(?:[^/\x00-\x20\x7f:~^?*[\\]+\/)*[^/\x00-\x20\x7f:~^?*[\\]+$/;

async function headCommit(source: SourceTree, head: string) {
  const seen = new Set<string>();
  while (head.startsWith('ref: ')) {
    const ref = head.slice(5);
    if (!refName.test(ref) || ref.includes('..') || ref.includes('@{') || ref.endsWith('.') ||
      ref.split('/').some(segment => segment.startsWith('.') || /\.lock$/i.test(segment)) || seen.size >= 32 || seen.has(ref)) {
      throw new Error('Git metadata must be stored inside the project without redirects.');
    }
    seen.add(ref);
    const loose = await source.read(`.git/${ref}`, 4096);
    if (loose) {
      head = loose.toString().trim();
      continue;
    }
    const packed = await source.read('.git/packed-refs', 16 * 1024 * 1024);
    const match = packed?.toString().split('\n').find(line => line.slice(line.indexOf(' ') + 1) === ref);
    if (!match) return undefined; // An unborn branch has no HEAD commit.
    head = match.slice(0, match.indexOf(' '));
  }
  if (!objectId.test(head)) throw new Error('Git HEAD does not contain a valid object ID.');
  return head;
}

function parsePatch(output: string) {
  const files: ProjectDiffFile[] = [];
  let offset = 0;
  while (offset < output.length && output[offset] !== '\0') {
    const end = output.indexOf('\0', offset);
    const row = /^(\d+|-)\t(\d+|-)\t([\s\S]+)$/.exec(output.slice(offset, end));
    if (end < 0 || !row) throw new Error('Git returned an invalid diff summary.');
    files.push({path: row[3], added: row[1] === '-' ? null : Number(row[1]), removed: row[2] === '-' ? null : Number(row[2])});
    offset = end + 1;
  }
  return {files, patch: output.slice(offset + 1)};
}

export async function readProjectDiff(root: string, native: DiffProjectFs): Promise<ProjectDiff> {
  if (!isAbsolute(root)) throw new Error('The project root must be absolute.');
  const capability = native.openDiffProjectRoot(root);
  try {
    return await readOpenedProjectDiff(root, sourceTree(native, capability));
  } finally {
    capability.close();
  }
}

async function readOpenedProjectDiff(root: string, source: SourceTree): Promise<ProjectDiff> {
  if (!await source.directory('.git')) return {status: 'not-repository'};
  const head = await source.read('.git/HEAD', 4096);
  if (!head) return {status: 'not-repository'};
  if (await source.read('.git/commondir', 4096)) throw new Error('Linked Git directories are not supported by the diff viewer.');

  const temporary = await realpath(tmpdir());
  const rel = relative(root, temporary);
  if (!(isAbsolute(rel) || rel === '..' || rel.startsWith(`..${sep}`))) {
    throw new Error('The diff viewer requires a temporary directory outside the project.');
  }
  const scratch = await mkdtemp(join(temporary, 'omgui-diff-'));
  try {
    const worktree = join(scratch, 'tree');
    const budget: SnapshotBudget = {files: 0, copied: 0, visited: 0, deadline: Date.now() + 15_000};
    await mkdir(worktree);
    const git = await localGit(scratch, root, worktree);
    const config = await source.read('.git/config', 1024 * 1024);
    const values = new Map<string, string>(config ? (await git(['config', '--file', '-', '--no-includes', '--null', '--list'], config))
      .split('\0').filter(Boolean).map(entry => {
        const split = entry.indexOf('\n');
        return split < 0 ? [entry, 'true'] : [entry.slice(0, split), entry.slice(split + 1)];
      }) : []);
    const format = values.get('extensions.objectformat') ?? 'sha1';
    if ((format !== 'sha1' && format !== 'sha256') || values.has('extensions.refstorage')) {
      throw new Error('This Git repository format is not supported by the diff viewer.');
    }
    const filemode = !/^(?:false|no|off|0|)$/i.test(values.get('core.filemode') ?? 'true');
    const autocrlf = values.get('core.autocrlf')?.toLowerCase();
    const eol = values.get('core.eol');
    await writeFile(join(scratch, 'config'), [
      '[core]',
      `repositoryFormatVersion = ${format === 'sha256' ? 1 : 0}`,
      `filemode = ${filemode}`,
      `autocrlf = ${autocrlf === 'input' ? 'input' : /^(?:true|yes|on|1)$/.test(autocrlf ?? '')}`,
      ...(eol === 'lf' || eol === 'crlf' ? [`eol = ${eol}`] : []),
      ...(format === 'sha256' ? ['[extensions]', 'objectFormat = sha256'] : []),
      '',
    ].join('\n'));
    const commit = await headCommit(source, head.toString().trim());
    // The snapshot never passes project-controlled refs or revisions as options.
    await writeFile(join(scratch, 'HEAD'), commit ? `${commit}\n` : 'ref: refs/heads/unborn\n');
    await mkdir(join(scratch, 'refs'));
    await snapshotObjects(source, join(scratch, 'objects'), budget);
    const index = await source.read('.git/index', 64 * 1024 * 1024);
    if (index) await writeFile(join(scratch, 'index'), index);
    for await (const {name} of source.entries('.git', budget)) {
      if (!/^sharedindex\.(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(name)) continue;
      const shared = await source.read(`.git/${name}`, 64 * 1024 * 1024);
      if (shared) await writeFile(join(scratch, name), shared);
    }
    if (await source.directory('.git/info')) {
      await mkdir(join(scratch, 'info'));
      for (const name of ['exclude', 'attributes']) {
        const data = await source.read(`.git/info/${name}`, 1024 * 1024);
        if (data) await writeFile(join(scratch, 'info', name), data);
      }
    }
    const untracked = await snapshotWorktree(source, worktree, git, budget);
    const base = commit ?? (await git(['mktree'])).trim();
    const {files, patch} = parsePatch(await git(['diff', '--no-ext-diff', '--no-textconv', '--no-renames', '--ignore-submodules=all', '--no-color', '--numstat', '-z', '--patch', base, '--']));
    const changed = new Set(files.map(file => file.path));
    for (const file of untracked) if (!changed.has(file.path)) files.push(file);
    return files.length ? {status: 'changed', files, patch} : {status: 'clean'};
  } finally {
    await rm(scratch, {recursive: true, force: true});
  }
}
