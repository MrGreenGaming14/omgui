import {execFileSync} from 'node:child_process';
import {existsSync, readFileSync} from 'node:fs';
import {dirname, isAbsolute, join, posix, relative, sep} from 'node:path';

interface MetadataPackage {
  id: string;
  name: string;
  manifest_path: string;
  targets: {name: string; kind: string[]; test: boolean; src_path: string}[];
  dependencies: {path?: string | null; kind: string | null; target: string | null}[];
}

export interface CargoTarget {
  name: string;
  kind: string[];
  test: boolean;
  file: string;
}

interface CargoPackage {
  name: string;
  directory: string;
  netd: boolean;
  omp: boolean;
  stub: boolean;
  targets: CargoTarget[];
  dependencies: {directory: string; kind: string | null; target: string | null}[];
  inputs: Set<string>;
  helpers: Set<string>;
}

export interface Workspace {
  packages: Map<string, CargoPackage>;
  directories: Map<string, string>;
  owner(file: string): string | undefined;
  reverse: Map<string, Set<string>>;
  closure(names: Iterable<string>, dev: boolean): Set<string>;
  fixtures(file: string, integration: boolean): Set<string>;
}

interface RustSource {
  inputs: Set<string>;
  modules: Set<string>;
}

const rustLiteral = /\/\/[^\r\n]*|\/\*[\s\S]*?\*\/|(\binclude(?:_str|_bytes)?\s*!\s*\(\s*)?\b(?:br|cr|r)(#*)"([\s\S]*?)"\2|(\binclude(?:_str|_bytes)?\s*!\s*\(\s*)?"((?:[^"\\]|\\[\s\S])*)"/g;

function repoPath(root: string, path: string) {
  const file = relative(root, path).split(sep).join('/');
  if (file === '..' || file.startsWith('../') || isAbsolute(file)) throw new Error(`Cargo path is outside the repository: ${path}`);
  return file;
}

export function cargoWorkspace(root: string, paths: Iterable<string>, cwd = root, changed: string[] = []): Workspace {
  const manifest = join(root, 'Cargo.toml');
  const packages = new Map<string, CargoPackage>();
  const directories = new Map<string, string>();
  const targetOwners = new Map<string, string>();
  const binaries = new Map<string, Set<string>>();
  const reverse = new Map<string, Set<string>>();
  const sources = new Map<string, RustSource>();
  const files = new Set(paths);
  for (const file of changed) files.add(file);
  const folders = new Set<string>();
  const basenames = new Map<string, string[]>();

  if (existsSync(manifest)) {
    const metadata: {workspace_members: string[]; packages: MetadataPackage[]} = JSON.parse(execFileSync('cargo', [
      'metadata', '--format-version=1', '--no-deps', '--offline', '--locked', '--manifest-path', manifest,
    ], {cwd, encoding: 'utf8'}));
    const members = new Set(metadata.workspace_members);
    for (const pkg of metadata.packages) {
      if (!members.has(pkg.id)) continue;
      const directory = repoPath(root, dirname(pkg.manifest_path));
      const targets = pkg.targets.map(({name, kind, test, src_path}) => ({name, kind, test, file: repoPath(root, src_path)}));
      packages.set(pkg.name, {
        name: pkg.name, directory, targets, inputs: new Set(), helpers: new Set(),
        dependencies: pkg.dependencies.flatMap(({path, kind, target}) => path ? [{directory: repoPath(root, path), kind, target}] : []),
        netd: false, omp: false, stub: false,
      });
      directories.set(directory, pkg.name);
      for (const {name, file, kind} of targets) {
        targetOwners.set(file, pkg.name);
        if (kind.includes('bin')) add(binaries, name, pkg.name);
      }
    }
  }

  function add(map: Map<string, Set<string>>, from: string, to: string) {
    const consumers = map.get(from);
    if (consumers) consumers.add(to);
    else map.set(from, new Set([to]));
  }

  function owner(file: string) {
    const target = targetOwners.get(file);
    if (target !== undefined) return target;
    let directory = posix.dirname(file);
    while (directory !== '.') {
      const name = directories.get(directory);
      if (name !== undefined) return name;
      directory = posix.dirname(directory);
    }
    return /^(?:(?:src|tests|fixtures|examples|benches)\/|[^/]+\.rs$)/.test(file) ? directories.get('') : undefined;
  }

  function pathInput(path: string, directory: string) {
    if (!path || path === '.' || path === '..' || path.startsWith('../')) return undefined;
    if (directory === path || directory.startsWith(`${path}/`)) return undefined;
    if (files.has(path)) return path;
    if (folders.has(path)) return `${path}/`;
    return undefined;
  }

  for (const file of files) {
    for (let slash = file.indexOf('/'); slash !== -1; slash = file.indexOf('/', slash + 1)) folders.add(file.slice(0, slash));
    const name = posix.basename(file);
    const matches = basenames.get(name);
    if (matches) matches.push(file);
    else basenames.set(name, [file]);
  }

  for (const pkg of packages.values()) {
    for (const dep of pkg.dependencies) {
      const name = directories.get(dep.directory);
      if (name !== undefined) add(reverse, name, pkg.name);
    }
  }

  for (const file of files) {
    if (!file.endsWith('.rs')) continue;
    const name = owner(file);
    if (!name || !existsSync(join(root, file))) continue;
    const pkg = packages.get(name)!;
    const text = readFileSync(join(root, file), 'utf8');
    const directory = posix.dirname(file);
    const inputs = new Set<string>();
    const modules = new Set<string>();
    for (const token of text.matchAll(rustLiteral)) {
      const raw = token[3] ?? token[5];
      if (!raw) continue;
      const value = raw.replaceAll('\\\\', '/');
      const binary = posix.basename(value).replace(/^CARGO_BIN_EXE_/, '').replace(/\.exe$/, '');
      for (const helper of binaries.get(binary) ?? []) {
        if (helper !== name) pkg.helpers.add(helper);
      }
      pkg.netd ||= /^(?:OMGUI_NETD|omgui-netd)$/.test(binary);
      pkg.stub ||= binary === 'OMGUI_SANDBOX_STUB' || binary === 'omgui-sandbox-stub';
      pkg.omp ||= binary === 'OMGUI_TEST_OMP';
      if (!/^[\w./@+ -]+$/.test(value) || !/[/.]/.test(value) || !/[^./]/.test(value)) continue;
      if (token[1] || token[4]) {
        const path = pathInput(posix.join(directory, value), pkg.directory);
        if (path) inputs.add(path);
        continue;
      }
      const literal = value.replace(/^\/|\/$/g, '');
      let matched = false;
      for (const base of [pkg.directory, '', directory]) {
        const path = pathInput(posix.join(base, literal), pkg.directory);
        if (path) {
          matched = true;
          inputs.add(path);
        }
      }
      if (!matched && !value.startsWith('/') && literal.includes('/')) {
        for (const path of basenames.get(posix.basename(literal)) ?? []) {
          if (path === literal || path.endsWith(`/${literal}`)) inputs.add(path);
        }
      }
    }
    for (const [, module] of text.matchAll(/\bmod\s+([a-zA-Z_]\w*)\s*;/g)) {
      for (const base of [directory, file.slice(0, -3)]) {
        for (const path of [posix.join(base, `${module}.rs`), posix.join(base, module, 'mod.rs')]) {
          if (files.has(path)) modules.add(path);
        }
      }
    }
    for (const path of inputs) pkg.inputs.add(path);
    for (const path of modules) pkg.inputs.add(path);
    sources.set(file, {inputs, modules});
  }

  for (const pkg of packages.values()) {
    for (const helper of pkg.helpers) add(reverse, helper, pkg.name);
  }

  function closure(names: Iterable<string>, dev: boolean) {
    const selected = new Set(names);
    for (const name of selected) {
      const pkg = packages.get(name)!;
      for (const dep of pkg.dependencies) {
        if (!dev && dep.kind === 'dev') continue;
        const dependency = directories.get(dep.directory);
        if (dependency !== undefined) selected.add(dependency);
      }
      if (dev) for (const helper of pkg.helpers) selected.add(helper);
    }
    return selected;
  }

  function fixtures(file: string, integration: boolean) {
    const result = new Set<string>();
    const visited = new Set([file]);
    for (const source of visited) {
      const refs = sources.get(source);
      if (!refs) continue;
      for (const path of refs.inputs) {
        if (path !== file) result.add(path);
        if (path.endsWith('.rs')) visited.add(path);
      }
      for (const path of refs.modules) {
        if (integration && path !== file) result.add(path);
        visited.add(path);
      }
    }
    return result;
  }

  return {packages, directories, owner, reverse, closure, fixtures};
}