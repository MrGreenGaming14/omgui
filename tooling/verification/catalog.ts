import {existsSync, readdirSync, readFileSync} from 'node:fs';
import {join, posix} from 'node:path';
import ts from 'typescript';
import {consumersOf, featureOf, importGraph, parseSource, product} from './graph.ts';
import type {Graph} from './graph.ts';
import {fixtureFile, scriptFile, standaloneTest} from './discovery-tests.ts';

export type Tier = 'static' | 'unit' | 'native' | 'runtime' | 'lifecycle';

export interface Check {
  id: string;
  feature: string;
  tier: Tier;
  file: string;
  platforms?: string[];
  group?: string;
}

export interface Catalog {
  features: string[];
  checks: Check[];
  dependencies: Record<string, string[]>;
  graph: Graph;
}

export interface SelectOptions {
  target?: string;
  all?: boolean;
  affected?: string[];
  failed?: string[];
  tiers?: Tier[];
  platform?: string;
}

const featureId = /^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$/;
const segment = /^[A-Za-z0-9]+(?:-[A-Za-z0-9]+)*$/;
const scenarioName = /^(.*)\.(runtime|lifecycle)\.([^.]+)$/;
const outcome = /^desktop\/features\/([^/]+)\/verify\/(.+)$/;
const unitFile = /^(desktop\/(?:app|ui|features\/[^/]+))\/(.*)\.test\.tsx?$/;
const buildTest = /^(desktop\/build)\/(.*)\.test\.mjs$/;
const nativeFile = /^(desktop\/features\/[^/]+)\/(native\/[^/]+)\.test\.mjs$/;
const addonFile = 'desktop/addon/test.mjs';
const scenarioPlatforms = ['linux', 'win32'];
const nativePlatforms = ['linux', 'win32', 'darwin'];
const staticChecks: Check[] = ['lint', 'tooling', 'typecheck'].map(behavior => ({
  id: `repo.${behavior}`, feature: 'repo', tier: 'static', file: 'desktop/package.json',
}));

function entries(root: string, dir: string) {
  const path = join(root, dir);
  return existsSync(path) ? readdirSync(path, {withFileTypes: true}) : [];
}

function desktopFiles(root: string) {
  const files = new Set<string>();
  function visit(dir: string) {
    for (const entry of entries(root, dir)) {
      const path = `${dir}/${entry.name}`;
      if (entry.isFile()) files.add(path);
      else if (entry.isDirectory() && entry.name !== 'node_modules' && path !== 'desktop/dist' && path !== 'desktop/native') visit(path);
    }
  }
  visit('desktop');
  return files;
}

function nativeExclusions(root: string) {
  const policy = '.github/ci/native-exclusions.json';
  const path = join(root, policy);
  const excluded = new Map<string, Set<string>>();
  if (!existsSync(path)) return excluded;
  const entries: unknown = JSON.parse(readFileSync(path, 'utf8'));
  if (!entries || typeof entries !== 'object' || Array.isArray(entries)) {
    throw new Error(`${policy}: expected native test paths keyed by platform`);
  }
  for (const [platform, paths] of Object.entries(entries)) {
    if (!nativePlatforms.includes(platform)) throw new Error(`${policy}: unknown platform ${JSON.stringify(platform)}`);
    if (!Array.isArray(paths)) throw new Error(`${policy}: expected an array of native test paths for ${platform}`);
    for (const file of paths) {
      if (typeof file !== 'string' || (!nativeFile.test(file) && file !== addonFile) || excluded.get(file)?.has(platform)) {
        throw new Error(`${policy}: invalid ${platform} native test path ${JSON.stringify(file)}`);
      }
      const platforms = excluded.get(file) ?? new Set<string>();
      platforms.add(platform);
      if (platforms.size === nativePlatforms.length) throw new Error(`${policy}: ${file} is excluded on every platform`);
      excluded.set(file, platforms);
    }
  }
  return excluded;
}

function scenarioMetadata(file: ts.SourceFile): Pick<Check, 'platforms' | 'group'> {
  const metadata: Pick<Check, 'platforms' | 'group'> = {platforms: ['linux']};
  const fields = ['run', 'platforms', 'group'];
  const seen = new Set<string>();
  const invalid = (message: string) => new Error(`${file.fileName}: ${message}`);
  function mark(name: string) {
    if (seen.has(name)) throw invalid(`duplicate ${name} export`);
    seen.add(name);
  }
  function callable(fn: ts.FunctionDeclaration | ts.FunctionExpression | ts.ArrowFunction) {
    mark('run');
    if (!fn.modifiers?.some(modifier => modifier.kind === ts.SyntaxKind.AsyncKeyword) ||
      !fn.body || ('asteriskToken' in fn && fn.asteriskToken)) throw invalid('run must be an async function');
  }
  function checkBinding(name: ts.BindingName) {
    if (ts.isIdentifier(name)) {
      if (fields.includes(name.text)) throw invalid(`declare the ${name.text} export directly`);
    } else {
      for (const element of name.elements) {
        if (ts.isBindingElement(element)) checkBinding(element.name);
      }
    }
  }
  for (const node of file.statements) {
    if (ts.isExportDeclaration(node) && node.exportClause) {
      const names = ts.isNamedExports(node.exportClause) ? node.exportClause.elements : [node.exportClause];
      for (const {name} of names) {
        if (fields.includes(name.text)) throw invalid(`declare the ${name.text} export directly`);
      }
    }
    if (!ts.canHaveModifiers(node)) continue;
    const modifiers = ts.getModifiers(node);
    if (!modifiers?.some(modifier => modifier.kind === ts.SyntaxKind.ExportKeyword) ||
      modifiers.some(modifier => modifier.kind === ts.SyntaxKind.DefaultKeyword)) continue;
    if (ts.isFunctionDeclaration(node) || ts.isClassDeclaration(node) || ts.isEnumDeclaration(node)) {
      const name = node.name?.text;
      if (name === 'run' && ts.isFunctionDeclaration(node)) callable(node);
      else if (name && fields.includes(name)) throw invalid(`invalid ${name} export`);
    } else if (ts.isVariableStatement(node)) {
      for (const {name, initializer} of node.declarationList.declarations) {
        if (!ts.isIdentifier(name)) {
          checkBinding(name);
          continue;
        }
        if (!fields.includes(name.text)) continue;
        if (name.text === 'run') {
          if (!initializer || !(ts.isArrowFunction(initializer) || ts.isFunctionExpression(initializer))) throw invalid('run must be an async function');
          callable(initializer);
          continue;
        }
        mark(name.text);
        if (!(node.declarationList.flags & ts.NodeFlags.Const) || !initializer) throw invalid(`${name.text} must be a literal exported const`);
        if (name.text === 'group') {
          if (!ts.isStringLiteral(initializer) || !segment.test(initializer.text)) throw invalid('group must be a non-empty check group id');
          metadata.group = initializer.text;
        } else {
          if (!ts.isArrayLiteralExpression(initializer) || !initializer.elements.length) throw invalid('platforms must be a non-empty literal array');
          const supported = new Set<string>();
          for (const entry of initializer.elements) {
            if (!ts.isStringLiteral(entry) || !scenarioPlatforms.includes(entry.text) || supported.has(entry.text)) throw invalid('platforms must contain unique linux or win32 values');
            supported.add(entry.text);
          }
          metadata.platforms = [...supported];
        }
      }
    }
  }
  if (!seen.has('run')) throw invalid('missing named async run export');
  return metadata;
}

export function discover(root: string): Catalog {
  const files = desktopFiles(root);
  const features = entries(root, 'desktop/features').filter(entry => entry.isDirectory()).map(entry => entry.name);
  for (const feature of features) {
    if (!featureId.test(feature) || ['addon', 'app', 'build', 'repo', 'ui'].includes(feature)) throw new Error(`desktop/features/${feature}: invalid or reserved feature id`);
  }
  const checks: Check[] = staticChecks.map(check => ({...check}));
  const ids = new Map(checks.map(check => [check.id, check.file]));
  const scenarios = new Map<string, ts.SourceFile>();
  const inferred: {check: Check; qualifiers: string[]}[] = [];
  const excluded = nativeExclusions(root);
  function add(check: Check) {
    const previous = ids.get(check.id);
    if (previous) throw new Error(`Duplicate check id ${check.id}: ${previous} and ${check.file}`);
    checks.push(check);
    ids.set(check.id, check.file);
  }
  function infer(file: string, area: string, path: string, tier: 'unit' | 'native') {
    const feature = posix.basename(area);
    const qualifiers = path.split('/').filter(part => part !== '__tests__');
    const behavior = qualifiers.pop()!;
    if (![behavior, ...qualifiers].every(part => segment.test(part))) throw new Error(`${file}: invalid check id`);
    const check: Check = {id: `${feature}.${behavior}`, feature, tier, file};
    if (tier === 'native') check.platforms = nativePlatforms.filter(platform => !excluded.get(file)?.has(platform));
    inferred.push({check, qualifiers: qualifiers.length ? qualifiers : [tier]});
  }
  for (const file of files) {
    if (fixtureFile.test(file)) continue;
    const scenario = outcome.exec(file);
    const match = scenarioName.exec(posix.basename(file));
    if (match && (scenario || scriptFile.test(file))) {
      const [, behavior, tier, extension] = match;
      if (!scenario || scenario[2] !== posix.basename(file) || !segment.test(behavior) || extension !== 'mjs') {
        throw new Error(`${file}: expected <behavior>.${tier}.mjs directly in a feature's verify/`);
      }
      const [, feature] = scenario;
      const parsed = parseSource(root, file);
      add({id: `${feature}.${behavior}`, feature, tier: tier as 'runtime' | 'lifecycle', file, ...scenarioMetadata(parsed)});
      scenarios.set(file, parsed);
      continue;
    }
    const unit = unitFile.exec(file) ?? buildTest.exec(file);
    const native = nativeFile.exec(file);
    if (unit) infer(file, unit[1], unit[2], 'unit');
    else if (native) infer(file, native[1], native[2], 'native');
    else if (file === addonFile) infer(file, 'desktop/addon', 'test', 'native');
    else if (standaloneTest(root, file)) {
      throw new Error(`${file}: unclassified desktop test; use *.test.ts[x] under app/, ui/ or features/, *.test.mjs under build/ or directly in a feature's native/, or addon/test.mjs`);
    }
  }
  for (const file of excluded.keys()) {
    if (!files.has(file)) throw new Error(`Missing native check: ${file}`);
  }
  const frequency = (values: string[]) => {
    const counts = new Map<string, number>();
    for (const value of values) counts.set(value, (counts.get(value) ?? 0) + 1);
    return counts;
  };
  const baseCounts = frequency(inferred.map(({check}) => check.id));
  for (const {check, qualifiers} of inferred) {
    if (ids.has(check.id) || baseCounts.get(check.id)! > 1) check.id += `.${qualifiers.join('.')}`;
  }
  const qualifiedCounts = frequency(inferred.map(({check}) => check.id));
  for (const {check} of inferred) {
    if (qualifiedCounts.get(check.id)! > 1) check.id += posix.extname(check.file);
    if (!features.includes(check.feature)) features.push(check.feature);
    add(check);
  }
  features.sort();
  checks.sort((a, b) => a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
  let graph: Graph | undefined;
  function buildGraph() {
    if (!graph) {
      graph = importGraph(root, files, features, scenarios);
      scenarios.clear();
    }
    return graph;
  }
  return {
    features,
    checks,
    get dependencies() { return buildGraph().dependencies; },
    get graph() { return buildGraph(); },
  };
}

function affected(catalog: Catalog, paths: string[]) {
  if (paths.includes('desktop/package.json')) return;
  const selected = new Set(catalog.checks.filter(check => check.tier === 'static'));
  const byFile = new Map(catalog.checks.filter(check => check.tier !== 'static').map(check => [check.file, check]));
  const features = new Set(catalog.features);
  const owners = new Set<string>();
  const unmappedFixtures = new Map<string, Set<Tier>>();
  let sharedRuntime = false;
  for (const path of paths) {
    let hasConsumer = false;
    for (const file of consumersOf(catalog.graph, path)) {
      const check = byFile.get(file);
      if (check) {
        selected.add(check);
        hasConsumer = true;
      }
      const feature = featureOf(file);
      if (feature && features.has(feature) && product(file)) {
        owners.add(feature);
        hasConsumer = true;
      }
    }
    const feature = featureOf(path);
    const sharedProduct = !feature && product(path);
    if (sharedProduct) sharedRuntime = true;
    if (hasConsumer || unitFile.test(path) || buildTest.test(path) || nativeFile.test(path) || path === addonFile) continue;
    if (feature && features.has(feature)) {
      const area = /^desktop\/features\/[^/]+\/(verify|native)\//.exec(path)?.[1];
      if (area === 'verify' && scenarioName.test(posix.basename(path))) continue;
      const tiers = unmappedFixtures.get(feature) ?? new Set<Tier>();
      if (area === 'native') tiers.add('native');
      else if (area) {
        tiers.add('runtime');
        tiers.add('lifecycle');
      } else tiers.add('unit');
      unmappedFixtures.set(feature, tiers);
    } else if (path.startsWith('tooling/driver/')) sharedRuntime = true;
    else if (!sharedProduct && !path.startsWith('tooling/')) return;
  }
  for (const check of catalog.checks) {
    const runtime = check.tier === 'runtime' || check.tier === 'lifecycle';
    if ((runtime && (sharedRuntime || owners.has(check.feature))) || unmappedFixtures.get(check.feature)?.has(check.tier)) selected.add(check);
  }
  return selected;
}

export function select(catalog: Catalog, options: SelectOptions): Check[] {
  const {target, tiers, platform} = options;
  const exact = target !== undefined && catalog.checks.some(check => check.id === target);
  if (target !== undefined && !exact && !catalog.features.includes(target) && !catalog.checks.some(check => check.feature === target)) {
    throw new Error(`Unknown verification target: ${target}`);
  }
  const changed = options.affected === undefined ? undefined : affected(catalog, options.affected);
  const failed = options.failed && new Set(options.failed);
  const checks = catalog.checks.filter(check =>
    (target === undefined || (exact ? check.id === target : check.feature === target)) &&
    (!changed || changed.has(check)) && (!failed || failed.has(check.id)) &&
    (!tiers || tiers.includes(check.tier)) && (!platform || !check.platforms || check.platforms.includes(platform)),
  );
  if (target !== undefined && !checks.length && options.affected === undefined && failed === undefined) {
    throw new Error(`No verification checks match ${target}${platform ? ` on ${platform}` : ''}`);
  }
  return checks;
}
