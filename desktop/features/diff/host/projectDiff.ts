import {execFile} from 'node:child_process';
import {close, constants} from 'node:fs';
import {access, copyFile, lstat, mkdir, mkdtemp, open, opendir, realpath, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {delimiter, isAbsolute, join, relative, sep} from 'node:path';
import {foldIndexKey, gitExecutable, ignoreIndexCase, precomposeUnicode, scratchNameConfig, unsafeIndexComponent} from './platform';
import {promisify} from 'node:util';
import type {ProjectDiff, ProjectDiffFile} from '../shared/projectDiff';

interface DiffProjectRoot {
  open(segments: string[], directory: boolean): number | null;
  close(): void;
}

type EntryKind = 'directory' | 'file' | 'link' | 'special';

type DiffProjectEntry = {name: string; directory: boolean; link: boolean} | {name: string; kind: EntryKind};

interface HandleDiffProjectRoot {
  directory(segments: string[]): boolean | Promise<boolean>;
  list(segments: string[], limit: number, remainingMs: number): DiffProjectEntry[] | Promise<DiffProjectEntry[]>;
  read(segments: string[], limit: number): Promise<Buffer | null>;
  snapshot(segments: string[], target: string, remaining: number): Promise<number | null>;
  close(): void;
}

export interface DiffProjectFs {
  openDiffProjectRoot(root: string): DiffProjectRoot | HandleDiffProjectRoot;
  linkDiffProjectFile(fd: number, target: string): boolean;
}

const release = promisify(close);

interface SourceEntry {
  name: string;
  isDirectory(): boolean;
  isFile(): boolean;
  isSymbolicLink(): boolean;
}

interface SourceTree {
  directory(path: string): Promise<boolean | undefined>;
  entries(path: string, budget: SnapshotBudget): AsyncGenerator<SourceEntry>;
  read(path: string, limit: number): Promise<Buffer | undefined>;
  snapshot(path: string, target: string, budget: SnapshotBudget): Promise<boolean>;
}

function segments(path: string) {
  return path ? path.split('/') : [];
}

function sourceTree(native: DiffProjectFs, root: DiffProjectRoot | HandleDiffProjectRoot): SourceTree {
  if ('list' in root) return handleTree(root);
  return descriptorTree(native, root);
}

function descriptorTree(native: DiffProjectFs, root: DiffProjectRoot): SourceTree {
  async function usingEntry<T>(path: string, directory: boolean, read: (fd: number) => Promise<T>) {
    const fd = root.open(segments(path), directory);
    if (fd == null) return;
    try {
      return await read(fd);
    } finally {
      await release(fd);
    }
  }
  return {
    directory(path) {
      return usingEntry(path, true, async () => true);
    },
    async *entries(path, budget) {
      const fd = root.open(segments(path), true);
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
    read(path, limit) {
      return usingEntry(path, false, fd => readMetadata(fd, limit));
    },
    async snapshot(path, target, budget) {
      return await usingEntry(path, false, async fd => {
        await snapshotFile(native, fd, target, budget);
        return true;
      }) ?? false;
    },
  };
}

function handleTree(root: HandleDiffProjectRoot): SourceTree {
  return {
    async directory(path) {
      return root.directory(segments(path));
    },
    async *entries(path, budget) {
      const remainingMs = budget.deadline - Date.now();
      if (remainingMs <= 0) throw new Error('This project exceeds the diff viewer’s traversal limit.');
      for (const item of await root.list(segments(path), 100_000 - budget.visited, remainingMs)) {
        if (++budget.visited > 100_000 || Date.now() >= budget.deadline) {
          throw new Error('This project exceeds the diff viewer’s traversal limit.');
        }
        const kind = entryKind(item);
        yield {
          name: item.name,
          isDirectory: () => kind === 'directory',
          isFile: () => kind === 'file',
          isSymbolicLink: () => kind === 'link',
        };
      }
    },
    async read(path, limit) {
      return await root.read(segments(path), limit) ?? undefined;
    },
    async snapshot(path, target, budget) {
      if (++budget.files > 100_000) throw new Error('This repository exceeds the diff viewer’s file limit.');
      const copied = await root.snapshot(segments(path), target, 256 * 1024 * 1024 - budget.copied);
      if (copied === null) return false;
      budget.copied += copied;
      return true;
    },
  };
}

function entryKind(item: DiffProjectEntry): EntryKind {
  if (!('kind' in item)) return item.link ? 'link' : item.directory ? 'directory' : 'file';
  switch (item.kind) {
    case 'directory': case 'file': case 'link': case 'special': return item.kind;
    default: throw new Error('The project diff helper returned an unknown entry kind.');
  }
}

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
    const candidate = await realpath(join(entry, gitExecutable)).catch(() => undefined);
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

interface IndexNames {
  ignoreCase: boolean;
  precompose: boolean;
}

const unrepresentable = 'The diff viewer cannot represent names that differ only by case or Unicode form.';

async function snapshotWorktree(source: SourceTree, worktree: string, git: Git, budget: SnapshotBudget, names: IndexNames) {
  const entries = await git(['ls-files', '--stage', '-z']);
  const gitName = (path: string) => names.precompose ? path.normalize('NFC') : path;
  const key = (path: string) => foldIndexKey(gitName(path), names.ignoreCase);
  const tracked = new Map<string, {name: string; gitlink: boolean}>();
  const ancestors = new Map<string, string>();
  const spellings = new Map<string, string>();
  const register = (spelling: string) => {
    const spellingKey = key(spelling);
    if ((spellings.get(spellingKey) ?? spelling) !== spelling) throw new Error(unrepresentable);
    spellings.set(spellingKey, spelling);
    return spellingKey;
  };
  for (const entry of entries.split('\0')) {
    if (!entry) continue;
    const name = entry.slice(entry.indexOf('\t') + 1);
    if (name.split('/').some(part => !part || part === '.' || part === '..' || part.toLowerCase() === '.git' ||
      unsafeIndexComponent(part))) {
      throw new Error('Git returned an unsafe index path.');
    }
    tracked.set(register(name), {name, gitlink: entry.startsWith('160000 ')});
    for (let slash = name.lastIndexOf('/'); slash > 0; slash = name.lastIndexOf('/', slash - 1)) {
      const ancestor = name.slice(0, slash);
      ancestors.set(register(ancestor), ancestor);
    }
  }

  const created = new Set<string>();
  const child = (parent: string, name: string) => parent ? `${parent}/${name}` : name;
  const exists = async (path: string) => {
    if (Date.now() >= budget.deadline) throw new Error('This project exceeds the diff viewer’s traversal limit.');
    return lstat(join(worktree, path)).then(() => true, (error: NodeJS.ErrnoException) => {
      if (error.code === 'ENOENT' || error.code === 'ENOTDIR') return false;
      throw error;
    });
  };
  const probe = join(worktree, '..', 'control-probe');
  let level = [{path: '', scratch: ''}];
  const untracked: string[] = [];
  while (level.length) {
    const candidates: {path: string; scratch: string; directory: boolean}[] = [];
    for (const dir of level) {
      const seen = new Set<string>();
      const exact = new Set<string>();
      const variants = new Set<string>();
      for await (const item of source.entries(dir.path, budget)) {
        if (item.name.toLowerCase() === '.git') continue;
        const path = child(dir.path, item.name);
        const pathKey = key(path);
        if (seen.has(pathKey)) throw new Error(unrepresentable);
        seen.add(pathKey);
        const indexed = tracked.get(pathKey);
        const control = item.name.toLowerCase();
        if (control === '.gitignore' || control === '.gitattributes') {
          if (item.name === control || indexed?.name.slice(indexed.name.lastIndexOf('/') + 1) === control) exact.add(control);
          else if (item.isFile()) variants.add(control);
        }
        const scratch = indexed?.name ?? ancestors.get(pathKey) ?? child(dir.scratch, gitName(item.name));
        if (item.isDirectory()) {
          if (!indexed?.gitlink) candidates.push({path, scratch, directory: true});
        } else if (indexed !== undefined || item.name === '.gitattributes' || item.name === '.gitignore') {
          if (item.isFile()) {
            if (await source.snapshot(path, join(worktree, scratch), budget)) created.add(scratch);
          } else if (item.isSymbolicLink() && indexed !== undefined) {
            throw new Error('The diff viewer cannot mirror a tracked symbolic link.');
          }
        }
        if (!item.isDirectory() && indexed === undefined && (item.isFile() || item.isSymbolicLink())) {
          candidates.push({path, scratch, directory: false});
        }
      }
      for (const name of variants) {
        if (exact.has(name)) continue;
        const scratch = child(dir.scratch, name);
        if (!await exists(scratch)) {
          if (await source.snapshot(child(dir.path, name), join(worktree, scratch), budget)) created.add(scratch);
          continue;
        }
        const resolves = await source.snapshot(child(dir.path, name), probe, budget);
        await rm(probe, {force: true});
        if (!resolves) throw new Error(unrepresentable);
      }
    }
    if (!candidates.length) break;
    const queries = candidates.map(item => `./${item.scratch}${item.directory ? '/' : ''}`);
    const output = await git(['check-ignore', '--no-index', '-z', '--stdin'], Buffer.from(`${queries.join('\0')}\0`), true);
    const ignored = new Set(output.split('\0'));
    level = [];
    for (let i = 0; i < candidates.length; i++) {
      const {path, scratch, directory} = candidates[i];
      if (ignored.has(queries[i]) && !(directory && ancestors.has(key(path)))) continue;
      if (directory) {
        await mkdir(join(worktree, scratch)).catch((error: NodeJS.ErrnoException) => {
          throw error.code === 'EEXIST' ? new Error(unrepresentable) : error;
        });
        created.add(scratch);
        level.push({path, scratch});
      } else {
        untracked.push(gitName(path));
      }
    }
  }
  const present = new Set<string>();
  const absent = new Set<string>();
  paths: for (const {name} of tracked.values()) {
    if (created.has(name)) continue;
    for (let slash = name.indexOf('/'); slash > 0; slash = name.indexOf('/', slash + 1)) {
      const ancestor = name.slice(0, slash);
      if (absent.has(ancestor)) continue paths;
      if (created.has(ancestor) || present.has(ancestor)) continue;
      if (!await exists(ancestor)) {
        absent.add(ancestor);
        continue paths;
      }
      present.add(ancestor);
    }
    if (await exists(name)) throw new Error(unrepresentable);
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
    if (!match) return undefined;
    head = match.slice(0, match.indexOf(' '));
  }
  if (!objectId.test(head)) throw new Error('Git HEAD does not contain a valid object ID.');
  return head;
}

function parsePatch(output: string) {
  const files: ProjectDiffFile[] = [];
  let offset = 0;
  function field() {
    const end = output.indexOf('\0', offset);
    if (end <= offset) throw new Error('Git returned an invalid diff summary.');
    const value = output.slice(offset, end);
    offset = end + 1;
    return value;
  }
  while (offset < output.length && output[offset] !== '\0') {
    const row = /^(\d+|-)\t(\d+|-)\t([\s\S]*)$/.exec(field());
    if (!row) throw new Error('Git returned an invalid diff summary.');
    const paths = row[3] ? {path: row[3]} : {previousPath: field(), path: field()};
    files.push({...paths, added: row[1] === '-' ? null : Number(row[1]), removed: row[2] === '-' ? null : Number(row[2])});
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
    const ignoreCase = ignoreIndexCase(values);
    const autocrlf = values.get('core.autocrlf')?.toLowerCase();
    const eol = values.get('core.eol');
    await writeFile(join(scratch, 'config'), [
      '[core]',
      `repositoryFormatVersion = ${format === 'sha256' ? 1 : 0}`,
      `filemode = ${filemode}`,
      `ignorecase = ${ignoreCase}`,
      ...scratchNameConfig(values),
      `autocrlf = ${autocrlf === 'input' ? 'input' : /^(?:true|yes|on|1)$/.test(autocrlf ?? '')}`,
      ...(eol === 'lf' || eol === 'crlf' ? [`eol = ${eol}`] : []),
      ...(format === 'sha256' ? ['[extensions]', 'objectFormat = sha256'] : []),
      '',
    ].join('\n'));
    const commit = await headCommit(source, head.toString().trim());
    await writeFile(join(scratch, 'HEAD'), commit ? `${commit}\n` : 'ref: refs/heads/unborn\n');
    await mkdir(join(scratch, 'refs'));
    await snapshotObjects(source, join(scratch, 'objects'), budget);
    const index = await source.read('.git/index', 64 * 1024 * 1024);
    if (index) await writeFile(join(scratch, 'index'), index);
    for await (const {name} of source.entries('.git', budget)) {
      if (!/^sharedindex\.(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(name)) continue;
      const remaining = 256 * 1024 * 1024 - budget.copied;
      const shared = await source.read(`.git/${name}`, Math.min(remaining, 64 * 1024 * 1024));
      if (shared) {
        budget.copied += shared.length;
        await writeFile(join(scratch, name), shared);
      }
    }
    if (await source.directory('.git/info')) {
      await mkdir(join(scratch, 'info'));
      for (const name of ['exclude', 'attributes']) {
        const data = await source.read(`.git/info/${name}`, 1024 * 1024);
        if (data) await writeFile(join(scratch, 'info', name), data);
      }
    }
    const untracked = await snapshotWorktree(source, worktree, git, budget, {ignoreCase, precompose: precomposeUnicode(values)});
    const diff = ['diff', '--no-ext-diff', '--no-textconv', '--find-renames', '--ita-invisible-in-index',
      '--no-color', '--numstat', '-z', '--patch'];
    const staged = parsePatch(await git([...diff, '--cached', ...(commit ? [commit] : []), '--']));
    const unstaged = parsePatch(await git([...diff, '--ignore-submodules=all', '--']));
    return staged.files.length || unstaged.files.length || untracked.length
      ? {status: 'changed', staged, unstaged, untracked} : {status: 'clean'};
  } finally {
    await rm(scratch, {recursive: true, force: true});
  }
}
