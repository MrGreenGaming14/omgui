import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {fileURLToPath} from 'node:url';
import {dirname, isAbsolute, join, relative, resolve, sep} from 'node:path';
import {discover} from './catalog.ts';
import type {Catalog} from './catalog.ts';
import {consumersOf} from './graph.ts';

const registry = '.github/ci/integration-tests.json';
const policy = '.github/ci/verification-removals.json';
const bufferLimit = 32 * 1024 * 1024;

type System = 'desktop' | 'rust';
type CheckKey = [system: System, id: string, kind: string];
type RemovalKey = ['obligation', ...CheckKey, platform: string | null] | ['coverage', input: string, ...CheckKey];
type Obligation = {system: System; id: string; kind: string; platform: string | null; file: string};
type Edge = {kind: string; from: string; to: string; detail?: string};
type Justification = {key: RemovalKey; reason: string};
type BlobInfo = {object: string; size: number};
type CargoPackage = {
  id: string;
  name: string;
  manifest_path: string;
  targets: {name: string; kind: string[]; test: boolean; src_path: string}[];
  dependencies: {path?: string | null; kind: string | null; target: string | null}[];
};

function git(root: string, ...args: string[]) {
  return execFileSync('git', ['-c', 'core.fsmonitor=false', ...args], {cwd: root, encoding: 'utf8', maxBuffer: bufferLimit});
}

function snapshot(root: string, commit: string, dest: string) {
  const files = new Map<string, BlobInfo>();
  const batch: (BlobInfo & {file: string})[] = [];
  const content = /(?:\.(?:[cm]?[jt]s|[jt]sx|rs)|(?:^|\/)Cargo\.(?:toml|lock))$/;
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
      cwd: root, input: batch.map(entry => `${entry.object}\n`).join(''), maxBuffer: bytes,
    });
    let offset = 0;
    for (const {object, file, size} of batch) {
      const header = `${object} blob ${size}\n`;
      if (data.toString('ascii', offset, offset + header.length) !== header) throw new Error(`Cannot read base blob: ${file}`);
      offset += header.length;
      writeFileSync(output(file), data.subarray(offset, offset + size));
      offset += size + 1;
    }
    batch.length = 0;
    bytes = 0;
  }
  for (const row of git(root, 'ls-tree', '-rlz', '--full-tree', commit).split('\0')) {
    if (!row) continue;
    const tab = row.indexOf('\t');
    const [mode, , object, length] = row.slice(0, tab).split(/ +/);
    if (mode !== '100644' && mode !== '100755') continue;
    const file = row.slice(tab + 1);
    if (file.split('/').some(part => !part || /^(?:\.|\.\.|\.git)$/i.test(part)) || (sep === '\\' && /[\\:]/.test(file))) {
      throw new Error(`Unsafe base path: ${JSON.stringify(file)}`);
    }
    const size = Number(length);
    files.set(file, {object, size});
    if (file !== policy && file !== registry && file !== '.github/ci/linux-native.json' && !content.test(file)) {
      writeFileSync(output(file), '');
      continue;
    }
    const record = size + object.length + 32;
    if (bytes + record > bufferLimit) flush();
    batch.push({object, file, size});
    bytes += record;
  }
  flush();
  return files;
}

function json<T>(root: string, path: string, fallback: T): T {
  const file = join(root, path);
  return existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : fallback;
}

function contains(root: string, path: string) {
  const file = join(root, path);
  if (!existsSync(file)) return false;
  const stat = statSync(file);
  return path.endsWith('/') ? stat.isDirectory() : stat.isFile();
}

function inventory(root: string, catalog: Catalog, cargoCwd: string) {
  const obligations = new Map<string, Obligation>();
  const edges = new Map<string, Edge>();
  const desktopChecks = new Map<string, CheckKey[]>();
  const fixtures = new Map<string, CheckKey[]>();
  const integrations = new Set<string>();
  function add([system, id, kind]: CheckKey, platform: string | null, file: string) {
    obligations.set(JSON.stringify(['obligation', system, id, kind, platform]), {system, id, kind, platform, file});
  }
  function edge(kind: string, from: string, to: string, detail?: string) {
    edges.set(JSON.stringify([kind, from, to, detail ?? null]), {kind, from, to, ...(detail === undefined ? {} : {detail})});
  }
  function index(map: Map<string, CheckKey[]>, path: string, check: CheckKey) {
    const values = map.get(path);
    if (values) values.push(check);
    else map.set(path, [check]);
  }
  for (const check of catalog.checks) {
    const key: CheckKey = ['desktop', check.id, check.tier];
    for (const platform of check.platforms ?? ['linux', 'win32']) add(key, platform, check.file);
    if (check.tier !== 'static') index(desktopChecks, check.file, key);
  }
  for (const [from, readers] of catalog.graph.reverse) {
    if (!contains(root, from)) continue;
    for (const to of readers) edge('desktop-import', from, to);
  }
  for (const [to, dependencies] of Object.entries(catalog.dependencies)) {
    for (const from of dependencies) edge('desktop-feature', from, to);
  }
  const manifest = join(root, 'Cargo.toml');
  if (existsSync(manifest)) {
    const script = fileURLToPath(new URL('../../.github/ci/ci_integrations.py', import.meta.url));
    const metadata: {workspace_root: string; workspace_members: string[]; packages: CargoPackage[]; fixtures: Record<string, string[]>} =
      JSON.parse(execFileSync(process.platform === 'win32' ? 'python' : 'python3', [script, manifest],
        {cwd: cargoCwd, encoding: 'utf8', maxBuffer: bufferLimit}));
    for (const [id, paths] of Object.entries(metadata.fixtures)) {
      for (const path of paths) {
        edge('rust-fixture', path, id);
        index(fixtures, path, ['rust', id, 'integration']);
      }
    }
    const members = new Set(metadata.workspace_members);
    const packages = metadata.packages.filter(pkg => members.has(pkg.id));
    const names = new Map(packages.map(pkg => [dirname(pkg.manifest_path), pkg.name]));
    for (const pkg of packages) {
      for (const target of pkg.targets) {
        const integration = target.kind.includes('test');
        if (!integration && (!target.test || target.kind.some(kind => ['custom-build', 'example', 'bench'].includes(kind)))) continue;
        const kind = integration ? 'integration' : target.kind.includes('bin') ? 'unit-bin' : 'unit-lib';
        const id = `${pkg.name}:${target.name}`;
        const file = relative(metadata.workspace_root, target.src_path).split(sep).join('/');
        if (file === '..' || file.startsWith('../') || isAbsolute(file)) throw new Error(`Cargo target ${id} is outside the workspace`);
        add(['rust', id, kind], null, file);
        if (integration) integrations.add(id);
      }
      for (const dep of pkg.dependencies) {
        const from = dep.path && names.get(dep.path);
        if (from) edge('rust-dependency', from, pkg.name, `${dep.kind ?? 'normal'}${dep.target ? ` (${dep.target})` : ''}`);
      }
    }
  }
  for (const {id, inputs: paths = []} of json<{id: string; inputs?: string[]}[]>(root, registry, [])) {
    if (!integrations.has(id)) continue;
    for (const path of paths) {
      if (!path || path.includes('\\') || path.replace(/\/$/, '').split('/').some(part => !part || part === '.' || part === '..') || isAbsolute(path)) {
        throw new Error(`${registry}: invalid fixture path ${JSON.stringify(path)} for ${id}`);
      }
      if (!contains(root, path)) continue;
      edge('rust-fixture', path, id);
      index(fixtures, path, ['rust', id, 'integration']);
    }
  }
  function coverage(input: string) {
    const checks = new Map<string, CheckKey>();
    function include(keys: CheckKey[] | undefined) {
      for (const key of keys ?? []) checks.set(JSON.stringify(key), key);
    }
    for (const reader of consumersOf(catalog.graph, input)) include(desktopChecks.get(reader));
    include(fixtures.get(input));
    for (let slash = input.indexOf('/'); slash !== -1; slash = input.indexOf('/', slash + 1)) {
      include(fixtures.get(input.slice(0, slash + 1)));
    }
    return checks;
  }
  return {obligations, edges, coverage};
}

function difference<T>(a: Map<string, T>, b: Map<string, T>) {
  return [...a.keys()].filter(key => !b.has(key)).sort().map(key => a.get(key)!);
}

function coverageInputs(edges: Map<string, Edge>, removedEdges: Edge[]) {
  const desktop = new Set<string>();
  const inputs = new Set<string>();
  for (const {kind, from} of removedEdges) {
    if (kind === 'desktop-import') desktop.add(from);
    else if (kind === 'rust-fixture') inputs.add(from);
  }
  if (!desktop.size) return inputs;
  const dependencies = new Map<string, string[]>();
  const directories = new Set<string>();
  function link(to: string, from: string) {
    const list = dependencies.get(to);
    if (list) list.push(from);
    else dependencies.set(to, [from]);
  }
  for (const {kind, from, to} of edges.values()) {
    if (kind !== 'desktop-import') continue;
    if (from.endsWith('/')) directories.add(from);
    link(to, from);
  }
  if (directories.size) {
    for (const to of dependencies.keys()) {
      if (to.endsWith('/')) continue;
      for (let slash = to.indexOf('/'); slash !== -1; slash = to.indexOf('/', slash + 1)) {
        const parent = to.slice(0, slash + 1);
        if (directories.has(parent)) link(parent, to);
      }
    }
  }
  for (const path of desktop) {
    inputs.add(path);
    for (const dependency of dependencies.get(path) ?? []) desktop.add(dependency);
  }
  return inputs;
}

function renames(root: string, base: string, missing: string[], files: Map<string, BlobInfo>) {
  const renamed = new Map<string, string>();
  if (!missing.length) return renamed;
  const paths = git(root, 'diff', '--name-status', '-z', '--find-renames', '--no-ext-diff', '--no-textconv', base, '--').split('\0');
  const added = new Set<string>();
  for (let i = 0; paths[i];) {
    const status = paths[i++];
    const file = paths[i++];
    if (status.startsWith('R')) renamed.set(file, paths[i++]);
    else if (status.startsWith('C')) added.add(paths[i++]);
    else if (status === 'A') added.add(file);
  }
  const candidates = missing.filter(path => !renamed.has(path));
  if (!candidates.length) return renamed;
  const sizes = new Set(candidates.map(path => files.get(path)!.size));
  const algorithm = git(root, 'rev-parse', '--show-object-format').trim();
  const unique = new Map<string, string | null>();
  for (const path of git(root, 'ls-files', '--others', '--exclude-standard', '-z').split('\0')) {
    if (path) added.add(path);
  }
  for (const file of added) {
    if (!existsSync(join(root, file))) continue;
    const stat = statSync(join(root, file));
    if (!stat.isFile() || !sizes.has(stat.size)) continue;
    const data = readFileSync(join(root, file));
    const object = createHash(algorithm).update(`blob ${data.length}\0`).update(data).digest('hex');
    unique.set(object, unique.has(object) ? null : file);
  }
  const matches = new Map<string, string | null>();
  for (const from of candidates) {
    const to = unique.get(files.get(from)!.object);
    if (to) matches.set(to, matches.has(to) ? null : from);
  }
  for (const [to, from] of matches) if (from) renamed.set(from, to);
  return renamed;
}

function justifications(root: string) {
  const entries = json<unknown>(root, policy, []);
  if (!Array.isArray(entries)) throw new Error(`${policy}: expected [{key, reason}]`);
  const result = new Map<string, string>();
  for (const entry of entries) {
    const key: unknown = entry?.key;
    const reason: unknown = entry?.reason;
    if (!Array.isArray(key) || key.length !== 5 ||
      !(key[0] === 'obligation' && key.slice(1, 4).every(part => typeof part === 'string' && part) && (key[4] === null || typeof key[4] === 'string') ||
        key[0] === 'coverage' && key.slice(1).every(part => typeof part === 'string' && part)) ||
      typeof reason !== 'string' || !reason.trim() || result.has(JSON.stringify(key))) {
      throw new Error(`${policy}: invalid or duplicate removal justification ${JSON.stringify(entry)}`);
    }
    result.set(JSON.stringify(key), reason.trim());
  }
  return result;
}

export function drift(root: string, catalog: Catalog, base: string) {
  root = resolve(root);
  const baseCommit = git(root, 'rev-parse', '--verify', '--end-of-options', `${base}^{commit}`).trim();
  const mergeBase = git(root, 'merge-base', 'HEAD', baseCommit).trim();
  const temp = mkdtempSync(join(tmpdir(), 'omgui-drift-'));
  const snapshotRoot = join(temp, 'base');
  try {
    const files = snapshot(root, mergeBase, snapshotRoot);
    const before = inventory(snapshotRoot, discover(snapshotRoot), temp);
    const after = inventory(root, catalog, temp);
    const addedObligations = difference(after.obligations, before.obligations);
    const removedObligations = difference(before.obligations, after.obligations);
    const addedEdges = difference(after.edges, before.edges);
    const removedEdges = difference(before.edges, after.edges);
    const inputs = coverageInputs(before.edges, removedEdges);
    const coverage = new Map<string, CheckKey[]>();
    if (inputs.size) {
      const surviving = new Set<string>();
      for (const [key, {system, id, kind}] of before.obligations) {
        if (after.obligations.has(key)) surviving.add(JSON.stringify([system, id, kind]));
      }
      for (const path of files.keys()) {
        let relevant = inputs.has(path);
        for (let slash = path.indexOf('/'); !relevant && slash !== -1; slash = path.indexOf('/', slash + 1)) {
          relevant = inputs.has(path.slice(0, slash + 1));
        }
        if (!relevant) continue;
        const checks: CheckKey[] = [];
        for (const [key, check] of before.coverage(path)) {
          if (surviving.has(key)) checks.push(check);
        }
        if (checks.length) coverage.set(path, checks);
      }
    }
    const missing = [...coverage.keys()].filter(path => !contains(root, path));
    const moved = renames(root, mergeBase, missing, files);
    const deleted = new Set(missing);
    const lostCoverage = [];
    const removals = new Map<string, {key: RemovalKey; explanation: string}>();
    function removal(key: RemovalKey, explanation: string) {
      removals.set(JSON.stringify(key), {key, explanation});
    }
    for (const {system, id, kind, platform} of removedObligations) {
      removal(['obligation', system, id, kind, platform], `Removed ${system} ${kind} check ${id}${platform ? ` on ${platform}` : ''}`);
    }
    for (const [input, checks] of coverage) {
      const currentInput = deleted.has(input) ? moved.get(input) : input;
      if (!currentInput || (currentInput !== input && !contains(root, currentInput))) continue;
      const covered = after.coverage(currentInput);
      for (const [system, id, kind] of checks) {
        if (covered.has(JSON.stringify([system, id, kind]))) continue;
        lostCoverage.push({input, currentInput, system, id, kind});
        removal(['coverage', currentInput, system, id, kind], `Lost ${system} ${kind} check ${id} coverage for ${currentInput}`);
      }
    }
    const prior = justifications(snapshotRoot);
    const current = justifications(root);
    const violations: string[] = [];
    const requiredJustifications = [];
    const justifiedRemovals: Justification[] = [];
    for (const [encoded, change] of removals) {
      const reason = current.get(encoded);
      if (reason !== undefined && reason !== prior.get(encoded)) justifiedRemovals.push({key: change.key, reason});
      else {
        requiredJustifications.push(change);
        violations.push(`${change.explanation}; add a reason for ${encoded} to ${policy}`);
      }
    }
    for (const [key, reason] of current) {
      if (reason !== prior.get(key) && !removals.has(key)) violations.push(`${policy}: unused removal justification ${key}`);
    }
    return {
      base, mergeBase, addedObligations, removedObligations, addedEdges, removedEdges,
      lostCoverage, violations, requiredJustifications, justifiedRemovals,
      explanation: 'Compared the working tree with its merge base. Coverage is static desktop graph reachability or declared Rust fixture inputs; deleted inputs with surviving checks are not coverage losses.',
    };
  } finally {
    rmSync(temp, {recursive: true, force: true});
  }
}
