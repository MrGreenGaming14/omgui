import {globSync, readFileSync} from 'node:fs';
import {join, posix} from 'node:path';
import policy from '../lint/imports.json' with {type: 'json'};
import {importRules} from '../lint/imports.ts';
import {cargoWorkspace} from './discovery-cargo.ts';
import {featureOf, parseSource, product} from './graph.ts';

type Reverse = Map<string, Set<string>>;

function closure(reverse: Reverse, name: string) {
  const reached = new Set([name]);
  for (const node of reached) {
    for (const consumer of reverse.get(node)!) reached.add(consumer);
  }
  return reached;
}

function blastRadius<T extends {name: string; revTrans: number}>(ranking: T[]) {
  ranking.sort((a, b) => b.revTrans - a.revTrans || (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return {...summary(ranking), ranking};
}

function summary(ranking: {revTrans: number}[]) {
  const mid = Math.floor(ranking.length / 2);
  const median = ranking.length ? (ranking[mid].revTrans + ranking[ranking.length - 1 - mid].revTrans) / 2 : 0;
  return {max: ranking[0]?.revTrans ?? 0, median};
}

function rustHealth(root: string) {
  const {packages, directories} = cargoWorkspace(root, []);
  const libraries = ['lib', 'rlib', 'dylib', 'cdylib', 'staticlib', 'proc-macro'];
  const implementations = new Set<string>();
  const apis = new Set<string>();
  const reverse: Reverse = new Map();
  for (const {name, targets} of packages.values()) {
    reverse.set(name, new Set());
    if (/^omgui-.*-api$/.test(name)) apis.add(name);
    else if (name !== 'omgui-app-node' && name !== 'omgui-ci-features' &&
        targets.some(target => target.kind.some(kind => libraries.includes(kind)))) implementations.add(name);
  }
  let implementationEdges = 0;
  for (const {name, dependencies} of packages.values()) {
    for (const {kind, directory} of dependencies) {
      const target = directories.get(directory);
      if (kind !== null || !target || target === name) continue;
      const consumers = reverse.get(target)!;
      if (consumers.has(name)) continue;
      consumers.add(name);
      if (implementations.has(name) && implementations.has(target)) implementationEdges++;
    }
  }
  const {max, median, ranking} = blastRadius(Array.from(packages.keys(), name => ({
    name, revTrans: closure(reverse, name).size - 1,
  })));
  const crates = ranking.map(row => ({...row, estimatedCratesRebuiltOnPrivateEdit: row.revTrans + 1}));
  return {
    implementationEdges, max, median,
    implementations: summary(ranking.filter(row => implementations.has(row.name))),
    apis: summary(ranking.filter(row => apis.has(row.name))),
    crates,
  };
}

function featureCycles(reverse: Reverse) {
  const reached = new Map<string, Set<string>>();
  for (const name of reverse.keys()) reached.set(name, closure(reverse, name));
  const cycles: string[][] = [];
  for (const [name, consumers] of reached) {
    const component = [...consumers].filter(other => reached.get(other)?.has(name));
    for (const member of component) reached.delete(member);
    if (component.length > 1) cycles.push(component.sort());
  }
  return cycles.sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0);
}

interface Project {
  files: string[];
  references: {path: string}[];
}

function projectRadius(root: string, features: Iterable<string>) {
  const desktop = join(root, 'desktop');
  const solution: Project = JSON.parse(readFileSync(join(desktop, 'tsconfig.json'), 'utf8'));
  const reverse: Reverse = new Map();
  const owned = new Map<string, Set<string>>();
  for (const {path} of solution.references) reverse.set(posix.normalize(path), new Set());
  for (const project of reverse.keys()) {
    const {files, references}: Project = JSON.parse(readFileSync(join(desktop, project), 'utf8'));
    for (const {path} of references) reverse.get(posix.join(posix.dirname(project), path))!.add(project);
    for (const file of files) {
      const path = `desktop/${file}`;
      const feature = featureOf(path);
      if (!feature || !product(path)) continue;
      if (!owned.has(feature)) owned.set(feature, new Set());
      owned.get(feature)!.add(project);
    }
  }

  // A changed declaration invalidates direct references. Further hops require
  // changed declarations in the consumers, so the full closure is an upper bound.
  return blastRadius(Array.from(features, name => {
    const projects = Array.from(owned.get(name)!, project => ({
      project, direct: reverse.get(project)!.size, revTrans: closure(reverse, project).size - 1,
    }));
    return {name, revTrans: Math.max(...projects.map(row => row.revTrans)), projects};
  }));
}

function typescriptHealth(root: string) {
  const paths = globSync('desktop/{app,ui,features}/**/*', {cwd: root}).map(path => path.replaceAll('\\', '/')).filter(product);
  const {sources, check, observed} = importRules(root, paths, policy);
  const reverse: Reverse = new Map();
  for (const path of sources.keys()) {
    const feature = featureOf(path);
    if (feature && !reverse.has(feature)) reverse.set(feature, new Set());
    check(parseSource(root, path), []);
  }
  for (const [from, dependencies] of observed) {
    const consumer = featureOf(from);
    if (!consumer) continue;
    for (const to of dependencies) {
      const dependency = featureOf(to);
      if (dependency && dependency !== consumer) reverse.get(dependency)?.add(consumer);
    }
  }
  const cycles = featureCycles(reverse);
  const {max, median, ranking} = projectRadius(root, reverse.keys());
  return {featureCycleCount: cycles.length, cycles, max, median, features: ranking};
}

export function graphHealth(root: string) {
  return {rust: rustHealth(root), typescript: typescriptHealth(root)};
}
