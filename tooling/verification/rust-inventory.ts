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

const literal = /'(?:\\.|[^'\\\n])'|\/\/[^\r\n]*|\/\*[\s\S]*?\*\/|(\binclude(?:_str|_bytes)?\s*!\s*\(\s*)?(?:\b[bc]?r(#*)"([\s\S]*?)"\2|"((?:[^"\\]|\\[\s\S])*)")/g;
const runners = platforms.map(({platform}) => platform);

interface Meta {
  name: string;
  value?: string;
  args: Meta[];
}

const escapes: Record<string, string> = {n: '\n', r: '\r', t: '\t'};

function stringValue(token: string) {
  if (!token.startsWith('"')) return token.slice(token.indexOf('"') + 1, token.lastIndexOf('"'));
  return token.slice(1, -1).replace(/\\(?:[nrt]|x[0-7][\da-fA-F]|u\{[\da-fA-F_]+\}|["\\])/g, escape => {
    if (escape[1] === 'u') return String.fromCodePoint(parseInt(escape.slice(3, -1).replaceAll('_', ''), 16));
    if (escape[1] === 'x') return String.fromCharCode(parseInt(escape.slice(2), 16));
    return escapes[escape[1]] ?? escape[1];
  });
}

function meta(input: string, strings: string[]): Meta {
  const name = /^[\w:]+/.exec(input)?.[0] ?? '';
  const index = /=\s*"(\d+)"$/.exec(input)?.[1];
  const value = index === undefined ? undefined : stringValue(strings[Number(index)]);
  const args: Meta[] = [];
  const open = input.indexOf('(');
  if (open !== -1) {
    let depth = 0;
    let start = open + 1;
    for (let i = start; i < input.length; i++) {
      if (input[i] === '(') depth++;
      else if (depth && input[i] === ')') depth--;
      else if (!depth && (input[i] === ',' || input[i] === ')')) {
        const arg = input.slice(start, i).trim();
        if (arg) args.push(meta(arg, strings));
        start = i + 1;
      }
    }
  }
  return {name, value, args};
}

function matches({name, value, args}: Meta, platform: string): boolean | undefined {
  if (name === 'test' || name === 'true') return true;
  if (name === 'false') return false;
  if (name === 'unix') return platform !== 'windows';
  if (name === 'windows') return platform === 'windows';
  if (name === 'target_os') return value === platform;
  if (name === 'target_family') return value === (platform === 'windows' ? 'windows' : 'unix');
  if (name === 'not') {
    const result = matches(args[0], platform);
    return result === undefined ? undefined : !result;
  }
  if (name === 'any' || name === 'all') {
    const any = name === 'any';
    let result: boolean | undefined = !any;
    for (const arg of args) {
      const match = matches(arg, platform);
      if (match === any) return any;
      if (match === undefined) result = undefined;
    }
    return result;
  }
}

function attributes(text: string, strings: string[]) {
  const attrs: Meta[] = [];
  for (const [, input] of text.matchAll(/#!?\s*\[\s*([^\]]+)\]/g)) {
    if (/^(?:cfg|cfg_attr|ignore|(?:\w+::)*test)\b/.test(input)) attrs.push(meta(input.trim(), strings));
  }
  return attrs;
}

function evaluate(attrs: Meta[], platform: string) {
  let enabled = true;
  let test = false;
  let ignored = false;
  const reasons: string[] = [];
  function apply(attr: Meta, certain: boolean) {
    if (attr.name === 'cfg_attr') {
      const condition = matches(attr.args[0], platform);
      if (condition !== false) for (let i = 1; i < attr.args.length; i++) apply(attr.args[i], certain && condition === true);
    } else if (attr.name === 'cfg') {
      if (certain && matches(attr.args[0], platform) === false) enabled = false;
    } else if (attr.name === 'ignore') {
      ignored ||= certain;
      reasons.push(attr.value?.trim() ?? '');
    } else if (/(?:^|::)test$/.test(attr.name)) test = true;
  }
  for (const attr of attrs) apply(attr, true);
  return {enabled, test, ignored, reasons};
}

export function rustInventory(root: string, files: Set<string>): RustInventory {
  const directories = new Map<string, string>();
  const owners = new Map<string, string>();
  const targets: Target[] = [];
  const dependencies: {pkg: string; directory: string; dev: boolean}[] = [];
  const binaries = new Map<string, string>();
  const source = new Map<string, {contents: string; code: string; strings: string[]; supported: string[]; automatic: Set<string>}>();
  const tests = new Set<string>();
  const manual: RustInventory['manual'] = [];
  const unsupported: string[] = [];
  const invalid = new Set<string>();
  const manualOnly = new Set<string>();
  const manualRoots = new Set<string>();
  const repo = (path: string) => relative(root, path).split(sep).join('/');
  for (const path of files) {
    if (!path.endsWith('.rs')) continue;
    const contents = readFileSync(join(root, path), 'utf8');
    const strings: string[] = [];
    const code = contents.replace(literal, (token, include, _hashes, raw, quoted) => {
      if (include) return include;
      if (raw === undefined && quoted === undefined) return ' ';
      return `"${strings.push(token) - 1}"`;
    });
    const inner = attributes(/^\s*(?:#!\s*\[[^\]]*\]\s*)*/.exec(code)![0], strings);
    const supported = inner.length ? runners.filter(platform => evaluate(inner, platform).enabled) : runners;
    const automatic = new Set<string>();
    source.set(path, {contents, code, strings, supported, automatic});
    if (!/\btest\b/.test(code)) continue;
    let found = false;
    const priorManual = manual.length;
    const scopes = [supported];
    for (const [token, attrs, module, name] of code.matchAll(/((?:#\s*\[[^\]]+\]\s*)+)(?:pub(?:\([^)]*\))?\s+)?(?:(mod\s+\w+\s*\{)|(?:async\s+)?fn\s+(\w+))|[{}]/g)) {
      const parent = scopes[scopes.length - 1];
      if (token === '{') scopes.push(parent);
      else if (token === '}') scopes.pop();
      else {
        const items = attributes(attrs, strings);
        if (module) {
          scopes.push(parent.filter(platform => evaluate(items, platform).enabled));
          continue;
        }
        const reasons = new Set<string>();
        let available = false;
        let test = false;
        for (const platform of runners) {
          const state = evaluate(items, platform);
          if (!state.test) continue;
          test = true;
          if (!state.enabled || !parent.includes(platform)) continue;
          available = true;
          if (!state.ignored) automatic.add(platform);
          for (const reason of state.reasons) reasons.add(reason);
        }
        if (!test) continue;
        tests.add(path);
        found = true;
        if (!available && supported.length) unsupported.push(`${path}::${name}`);
        if (reasons.has('')) invalid.add(path);
        else if (reasons.size) manual.push({path: `${path}::${name}`, reason: `Manual: ${[...reasons].join('; ')}`});
      }
    }
    if (/#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]/.test(code)) tests.add(path);
    if (found && !automatic.size && supported.length && !invalid.has(path)) {
      if (!/\bmod\s+\w+\s*;|\binclude\s*!/.test(code)) manualOnly.add(path);
      else if (manual.length > priorManual) manualRoots.add(path);
    }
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
        const supported = source.get(path)?.supported ?? runners;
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
  const unresolved = new Set<string>();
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
  for (const [path, {contents, code, strings}] of source) {
    const pkg = owner(path);
    if (!pkg) continue;
    const dir = posix.dirname(path);
    const crate = byPackage.get(pkg)!;
    const imports = new Set<string>();
    const refs = new Set<string>();
    if (/\binclude\s*!/.test(code)) unresolved.add(path);
    for (const [, index, name] of code.matchAll(/(?:#\[path\s*=\s*"(\d+)"\]\s*)?(?:pub(?:\([^)]*\))?\s+)?\bmod\s+(\w+)\s*;/g)) {
      const override = index === undefined ? undefined : stringValue(strings[Number(index)]);
      const base = /\/(?:lib|main|mod)\.rs$/.test(path) || owners.has(path) ? dir : path.slice(0, -3);
      let resolved = false;
      for (const candidate of override ? [posix.join(dir, override)] : [posix.join(base, `${name}.rs`), posix.join(base, name, 'mod.rs')]) {
        if (source.has(candidate)) {
          imports.add(candidate);
          resolved = true;
        }
      }
      if (!resolved) unresolved.add(path);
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
  const manualModules = new Set<string>();
  const active = targets.filter(target => {
    const id = `cargo:${target.pkg}:${target.stage}`;
    const reachable = new Set([target.path]);
    const automatic = new Set<string>();
    let manualTree = target.stage === 'integrations' && manualRoots.has(target.path);
    for (const path of reachable) {
      if (manualTree && (unresolved.has(path) || invalid.has(path))) manualTree = false;
      if (target.stage === 'integrations') for (const platform of source.get(path)?.automatic ?? []) automatic.add(platform);
      if (target.binary) for (const child of modules.get(path) ?? []) reachable.add(child);
    }
    // An ignored integration can import fixtures, or more tests. Only excuse a fully resolved tree.
    if (manualTree && !automatic.size) {
      for (const path of reachable) manualModules.add(path);
      return false;
    }
    for (const path of reachable) {
      claims.set(path, id);
      for (const input of references.get(path) ?? []) {
        if (!input.endsWith('.rs')) claims.set(input, id);
      }
    }
    if (automatic.size) target.platforms = target.platforms.filter(platform => automatic.has(platform));
    return true;
  });
  for (const path of manualModules) if (!claims.has(path)) manualOnly.add(path);
  return {directories, dependencies, owner, helpers, daemon, references, tests, targets: active, claims, invalid, manual, unsupported, manualOnly};
}
