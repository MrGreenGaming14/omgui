import {execFileSync} from 'node:child_process';
import {readFileSync} from 'node:fs';
import {dirname, join, posix, relative, sep} from 'node:path';
import {platforms} from './platforms.ts';

interface Metadata {
  workspace_members: string[];
  packages: {
    id: string; name: string; manifest_path: string;
    dependencies: {path?: string; kind: string | null}[];
    targets: {src_path: string; name: string; kind: string[]; test: boolean; doctest: boolean}[];
  }[];
}

interface Target {
  path: string; name: string; pkg: string; stage: string; platforms: string[]; binary: boolean; doctest: boolean;
}

export interface RustInventory {
  directories: Map<string, string>;
  dependencies: {pkg: string; directory: string; dev: boolean}[];
  owner(path: string): string | undefined;
  helpers: [string, string][];
  daemon: Set<string>;
  references: Map<string, Set<string>>;
  tests: Set<string>;
  targets: Target[];
  claims: Map<string, string>;
  invalid: Set<string>;
  manual: {path: string; reason: string}[];
  unsupported: string[];
  manualOnly: Set<string>;
}

const testAttribute = /#\s*\[\s*(?:\w+::)*test\b/;
const moduleAttribute = /#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]/;
const ignore = /#\s*\[\s*ignore\s*=\s*"((?:[^"\\]|\\.)*)"\s*\]/;
const literal = /'(?:\\.|[^'\\\n])'|\/\/[^\r\n]*|\/\*[\s\S]*?\*\/|(\binclude(?:_str|_bytes)?\s*!\s*\(\s*)?(?:b?r(#*)"([\s\S]*?)"\2|"((?:[^"\\]|\\[\s\S])*)")/g;
const syntax = new RegExp(`#!?\\s*\\[[^\\]]*\\]|${literal.source}`, 'g');

function supportedPlatforms(attributes: string) {
  return platforms.filter(({platform}) => {
    for (const [, cfg] of attributes.matchAll(/#!?\s*\[\s*cfg\s*\(\s*([^\]\n]+?)\s*\)\s*\]/g)) {
      const os = /^target_os\s*=\s*"(\w+)"$/.exec(cfg)?.[1];
      if (os && os !== platform || cfg === 'unix' && platform === 'windows' || cfg === 'windows' && platform !== 'windows') return false;
    }
    return true;
  }).map(({platform}) => platform);
}

export function rustInventory(root: string, files: Set<string>): RustInventory {
  const directories = new Map<string, string>();
  const owners = new Map<string, string>();
  const targets: Target[] = [];
  const dependencies: {pkg: string; directory: string; dev: boolean}[] = [];
  const binaries = new Map<string, string>();
  const source = new Map<string, {contents: string; code: string}>();
  const tests = new Set<string>();
  const manual: RustInventory['manual'] = [];
  const unsupported: string[] = [];
  const invalid = new Set<string>();
  const manualOnly = new Set<string>();
  const repo = (path: string) => relative(root, path).split(sep).join('/');
  for (const path of files) {
    if (!path.endsWith('.rs')) continue;
    const contents = readFileSync(join(root, path), 'utf8');
    const text = contents.replace(syntax, token => token.startsWith('#') ? token : ' ');
    source.set(path, {contents, code: text});
    if (!testAttribute.test(text) && !moduleAttribute.test(text)) continue;
    tests.add(path);
    let automatic = false;
    let ignored = false;
    let excluded = false;
    for (const [, attrs, name] of text.matchAll(/((?:#\s*\[[^\]]+\]\s*)+)(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+(\w+)/g)) {
      if (!testAttribute.test(attrs)) continue;
      if (!supportedPlatforms(attrs).length) {
        excluded = true;
        unsupported.push(`${path}::${name}`);
      } else if (!/#\s*\[\s*ignore\b/.test(attrs)) automatic = true;
      else {
        const reason = ignore.exec(attrs)?.[1].trim();
        if (!reason) invalid.add(path);
        else {
          ignored = true;
          manual.push({path: `${path}::${name}`, reason: `Manual: ${reason}`});
        }
      }
    }
    if ((ignored || excluded) && !automatic && !invalid.has(path) && !/\bmod\s+\w+\s*;/.test(text)) manualOnly.add(path);
  }
  if (files.has('Cargo.toml')) {
    const metadata: Metadata = JSON.parse(execFileSync('cargo', ['metadata', '--format-version=1', '--no-deps', '--offline', '--locked'], {cwd: root, encoding: 'utf8'}));
    const members = new Set(metadata.workspace_members);
    for (const pkg of metadata.packages) {
      if (!members.has(pkg.id)) continue;
      directories.set(repo(dirname(pkg.manifest_path)), pkg.name);
      for (const dep of pkg.dependencies) {
        if (dep.path) dependencies.push({pkg: pkg.name, directory: repo(dep.path), dev: dep.kind === 'dev'});
      }
      for (const target of pkg.targets) {
        const path = repo(target.src_path);
        owners.set(path, pkg.name);
        if (target.kind.includes('bin')) binaries.set(target.name, pkg.name);
        if (!target.test && !target.doctest) continue;
        const text = source.get(path)?.code ?? '';
        const supported = supportedPlatforms(text.match(/#!\s*\[[^\]]*\]/g)?.join('') ?? '');
        const binary = target.test && !manualOnly.has(path);
        if (!supported.length && !invalid.has(path)) unsupported.push(path);
        else if (binary || target.doctest) {
          targets.push({path, name: target.name, pkg: pkg.name, stage: target.kind.includes('test') ? 'integrations' : 'units',
            platforms: binary ? supported : supported.filter(platform => platform === 'linux'), binary, doctest: target.doctest});
          if (!target.test && tests.has(path) && !manualOnly.has(path)) invalid.add(path);
        }
      }
    }
  }
  function owner(path: string) {
    if (owners.has(path)) return owners.get(path);
    for (let dir = posix.dirname(path); dir !== '.'; dir = posix.dirname(dir)) {
      if (directories.has(dir)) return directories.get(dir);
    }
    if (/^(?:(?:src|tests|fixtures|examples|benches)\/|[^/]+\.rs$)/.test(path)) return directories.get('');
  }
  const modules = new Map<string, Set<string>>();
  const references = new Map<string, Set<string>>();
  const helpers: [string, string][] = [];
  const daemon = new Set<string>();
  const folders = new Set<string>();
  const suffixes = new Map<string, string[]>();
  for (const path of files) {
    for (let slash = path.indexOf('/'); slash >= 0; slash = path.indexOf('/', slash + 1)) {
      const suffix = path.slice(slash + 1);
      if (!suffix.includes('/')) break;
      const matches = suffixes.get(suffix);
      if (matches) matches.push(path);
      else suffixes.set(suffix, [path]);
    }
    for (let dir = posix.dirname(path); dir !== '.' && !folders.has(dir); dir = posix.dirname(dir)) folders.add(dir);
  }
  const byPackage = new Map([...directories].map(([dir, pkg]) => [pkg, dir]));
  for (const [path, {contents, code}] of source) {
    const pkg = owner(path);
    if (!pkg) continue;
    const dir = posix.dirname(path);
    const crate = byPackage.get(pkg)!;
    const imports = new Set<string>();
    const refs = new Set<string>();
    for (const [, override, name] of code.matchAll(/(?:#\[path\s*=\s*"([^"]+)"\]\s*)?(?:pub(?:\([^)]*\))?\s+)?\bmod\s+(\w+)\s*;/g)) {
      const base = /\/(?:lib|main|mod)\.rs$/.test(path) || owners.has(path) ? dir : path.slice(0, -3);
      for (const candidate of override ? [posix.join(dir, override)] : [posix.join(base, `${name}.rs`), posix.join(base, name, 'mod.rs')]) {
        if (source.has(candidate)) imports.add(candidate);
      }
    }
    for (const [, include, , raw, quoted] of contents.matchAll(literal)) {
      const value = (raw ?? quoted)?.replaceAll('\\\\', '/');
      if (!value) continue;
      const bin = posix.basename(value).replace(/^CARGO_BIN_EXE_/, '').replace(/\.exe$/, '');
      const helper = binaries.get(bin);
      if (helper && helper !== pkg) helpers.push([helper, pkg]);
      if (bin === 'omgui-netd' || bin === 'OMGUI_NETD') daemon.add(pkg);
      if (!/^[\w./@+ -]+$/.test(value) || !/[/.]/.test(value) || !/[^./]/.test(value)) continue;
      let matched = false;
      for (const base of include ? [dir] : [dir, crate, '']) {
        const input = posix.join(base, value).replace(/\/$/, '');
        if (input === '.' || input.startsWith('../') || input === crate || crate.startsWith(input + '/')) continue;
        matched ||= files.has(input) || folders.has(input);
        refs.add(folders.has(input) ? `${input}/` : input);
        if (include && /^include\s*!/.test(include) && source.has(input)) imports.add(input);
      }
      if (!matched && !include) for (const input of suffixes.get(value) ?? []) refs.add(input);
    }
    modules.set(path, imports);
    references.set(path, refs);
  }
  const claims = new Map<string, string>();
  for (const target of targets) {
    const id = `cargo:${target.pkg}:${target.stage}`;
    const reachable = new Set([target.path]);
    for (const path of reachable) {
      claims.set(path, id);
      if (target.binary) for (const child of modules.get(path) ?? []) reachable.add(child);
      for (const input of references.get(path) ?? []) {
        if (!input.endsWith('.rs')) claims.set(input, id);
      }
    }
  }
  return {directories, dependencies, owner, helpers, daemon, references, tests, targets, claims, invalid, manual, unsupported, manualOnly};
}
