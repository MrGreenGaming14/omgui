import {execFileSync} from 'node:child_process';
import {mkdirSync, writeFileSync} from 'node:fs';
import {dirname, join, sep} from 'node:path';

const bufferLimit = 32 * 1024 * 1024;
const source = /(?:\.(?:[cm]?[jt]s|[jt]sx|rs|toml)|(?:^|\/)(?:Cargo\.lock|rust-toolchain|\.cargo\/config|verification-removals\.json))$/;

export interface TreeEntry {mode: string; object: string; size: number}

export function git(root: string, ...args: string[]) {
  return execFileSync('git', ['-c', 'core.fsmonitor=false', ...args], {
    cwd: root, encoding: 'utf8', maxBuffer: bufferLimit, stdio: ['ignore', 'pipe', 'pipe'],
  });
}

export function tree(root: string, commit: string) {
  const files = new Map<string, TreeEntry>();
  for (const row of git(root, 'ls-tree', '-rlz', '--full-tree', commit).split('\0')) {
    if (!row) continue;
    const tab = row.indexOf('\t');
    const [mode, , object, size] = row.slice(0, tab).split(/ +/);
    files.set(row.slice(tab + 1), {mode, object, size: Number(size)});
  }
  return files;
}

export function snapshot(root: string, files: Map<string, TreeEntry>, dest: string) {
  const batch: [file: string, entry: TreeEntry][] = [];
  const directories = new Set<string>();
  let bytes = 0;
  function output(file: string) {
    const path = join(dest, file);
    const directory = dirname(path);
    if (!directories.has(directory)) {
      mkdirSync(directory, {recursive: true});
      directories.add(directory);
    }
    return path;
  }
  function flush() {
    if (!batch.length) return;
    const data = execFileSync('git', ['cat-file', '--batch'], {
      cwd: root, input: batch.map(([, {object}]) => `${object}\n`).join(''), maxBuffer: bytes,
    });
    let offset = 0;
    for (const [file, {object, size}] of batch) {
      const header = `${object} blob ${size}\n`;
      if (data.toString('ascii', offset, offset + header.length) !== header) throw new Error(`Cannot read blob: ${file}`);
      offset += header.length;
      writeFileSync(output(file), data.subarray(offset, offset + size));
      offset += size + 1;
    }
    batch.length = 0;
    bytes = 0;
  }
  for (const [file, entry] of files) {
    if (entry.mode !== '100644' && entry.mode !== '100755') continue;
    if (file.split('/').some(part => !part || /^(?:\.|\.\.|\.git)$/i.test(part)) || (sep === '\\' && /[\\:]/.test(file))) {
      throw new Error(`Unsafe snapshot path: ${JSON.stringify(file)}`);
    }
    if (!source.test(file)) {
      writeFileSync(output(file), '');
      continue;
    }
    const record = entry.size + entry.object.length + 32;
    if (bytes + record > bufferLimit) flush();
    batch.push([file, entry]);
    bytes += record;
  }
  flush();
}
