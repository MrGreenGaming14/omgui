import {createHash} from 'node:crypto';
import {existsSync, mkdtempSync, readFileSync, rmSync, statSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import ts from 'typescript';
import {discover} from './catalog.ts';
import type {Catalog} from './catalog.ts';
import {cargoWorkspace} from './discovery-cargo.ts';
import {git, snapshot, tree} from './discovery-git.ts';
import type {TreeEntry} from './discovery-git.ts';
import {consumersOf} from './graph.ts';
import {platforms} from './platforms.ts';

const policy = '.github/ci/verification-removals.json';
const fixtures = '.github/ci/lint-fixtures.json';

type System = 'desktop' | 'rust';
type CheckKey = [system: System, id: string, kind: string];
type RemovalKey = ['obligation', ...CheckKey, platform: string | null] | ['coverage', input: string, ...CheckKey]
  | ['lint-fixture', suite: string, id: string];
type Obligation = {system: System; id: string; kind: string; platform: string | null; file: string};
type Edge = {kind: string; from: string; to: string; detail?: string};
type Justification = {key: RemovalKey; reason: string};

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

function inventory(root: string, catalog: Catalog, files: Iterable<string>, cargoCwd: string) {
  const obligations = new Map<string, Obligation>();
  const edges = new Map<string, Edge>();
  const desktopChecks = new Map<string, CheckKey[]>();
  const fixtures = new Map<string, CheckKey[]>();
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
    for (const platform of check.platforms ?? platforms.map(runner => runner.node)) add(key, platform, check.file);
    if (check.tier !== 'static') index(desktopChecks, check.file, key);
  }
  for (const [from, readers] of catalog.graph.reverse) {
    if (!contains(root, from)) continue;
    for (const to of readers) edge('desktop-import', from, to);
  }
  for (const [to, dependencies] of Object.entries(catalog.dependencies)) {
    for (const from of dependencies) edge('desktop-feature', from, to);
  }
  const cargo = cargoWorkspace(root, files, cargoCwd);
  for (const pkg of cargo.packages.values()) {
    for (const target of pkg.targets) {
      const integration = target.kind.includes('test');
      if (!integration && (!target.test || target.kind.some(kind => ['custom-build', 'example', 'bench'].includes(kind)))) continue;
      const kind = integration ? 'integration' : target.kind.includes('bin') ? 'unit-bin' : 'unit-lib';
      const id = `${pkg.name}:${target.name}`;
      const check: CheckKey = ['rust', id, kind];
      add(check, null, target.file);
      for (const path of cargo.fixtures(target.file, integration)) {
        if (!contains(root, path)) continue;
        edge('rust-fixture', path, id);
        index(fixtures, path, check);
      }
    }
    for (const dep of pkg.dependencies) {
      const from = cargo.directories.get(dep.directory);
      if (from) edge('rust-dependency', from, pkg.name, `${dep.kind ?? 'normal'}${dep.target ? ` (${dep.target})` : ''}`);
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

function renames(root: string, base: string, missing: string[], files: Map<string, TreeEntry>) {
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

function lintFixtures(root: string, paths: string[]) {
  const suites: Record<string, string[]> = {};
  for (const path of paths) {
    if (!path.startsWith('tooling/lint/') && !path.startsWith('crates/omgui-api-lint/')) continue;
    if (!contains(root, path)) continue;
    if (/^tooling\/lint\/.+\.test\.ts$/.test(path)) {
      const source = ts.createSourceFile(path, readFileSync(join(root, path), 'utf8'), ts.ScriptTarget.Latest);
      const ids: string[] = [];
      for (const node of source.statements) {
        if (!ts.isExpressionStatement(node) || !ts.isCallExpression(node.expression)) continue;
        const {expression, arguments: [id]} = node.expression;
        if (!ts.isIdentifier(expression) || expression.text !== 'test') continue;
        if (!id || !ts.isStringLiteralLike(id) || !id.text.trim() || ids.includes(id.text)) {
          throw new Error(`${path}: lint tests need unique literal case names`);
        }
        ids.push(id.text);
      }
      suites[path] = ids.sort();
    } else if (path.startsWith('crates/omgui-api-lint/')) {
      if (path.includes('/fixtures/')) (suites['omgui-api-lint'] ??= []).push(path);
      else if (path.endsWith('.rs')) {
        const text = readFileSync(join(root, path), 'utf8');
        const ids = [...text.matchAll(/#\s*\[\s*test\s*\]\s*(?:#\[[^\]]+\]\s*)*fn\s+(\w+)/g)].map(match => match[1]);
        if (ids.length) suites[path] = ids.sort();
      }
    }
  }
  suites['omgui-api-lint']?.sort();
  return suites;
}

function justifications(root: string) {
  const entries = json<unknown>(root, policy, []);
  if (!Array.isArray(entries)) throw new Error(`${policy}: expected [{key, reason}]`);
  const result = new Map<string, string>();
  for (const entry of entries) {
    const key: unknown = entry?.key;
    const reason: unknown = entry?.reason;
    if (!Array.isArray(key) ||
      !(key.length === 5 && key[0] === 'obligation' && key.slice(1, 4).every(part => typeof part === 'string' && part) && (key[4] === null || typeof key[4] === 'string') ||
        (key.length === 5 && key[0] === 'coverage' || key.length === 3 && key[0] === 'lint-fixture') &&
        key.slice(1).every(part => typeof part === 'string' && part)) ||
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
    const files = tree(root, mergeBase);
    for (const [file, {mode}] of files) if (mode !== '100644' && mode !== '100755') files.delete(file);
    snapshot(root, files, snapshotRoot);
    const before = inventory(snapshotRoot, discover(snapshotRoot), files.keys(), temp);
    const currentFiles = git(root, 'ls-files', '-z', '--cached', '--others', '--exclude-standard').split('\0').filter(Boolean);
    const after = inventory(root, catalog, currentFiles, temp);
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
    const cases = lintFixtures(root, currentFiles);
    const recorded = json<Record<string, string[]>>(root, fixtures, {});
    const baseline = json<Record<string, string[]>>(snapshotRoot, fixtures, {});
    for (const [suite, ids] of Object.entries(baseline)) {
      for (const id of ids) {
        if (!cases[suite]?.includes(id)) removal(['lint-fixture', suite, id], `Removed lint case ${suite}: ${id}`);
      }
    }
    for (const suite of new Set([...Object.keys(cases), ...Object.keys(recorded)])) {
      if (JSON.stringify(cases[suite]) !== JSON.stringify(recorded[suite])) {
        violations.push(`${fixtures}: expected ${suite} to list ${JSON.stringify(cases[suite] ?? [])}`);
      }
    }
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
      explanation: 'Compared the working tree with its merge base. Coverage is static desktop graph reachability or Rust fixture references; deleted inputs with surviving checks are not coverage losses.',
    };
  } finally {
    rmSync(temp, {recursive: true, force: true});
  }
}
