import {globSync} from 'node:fs';
import policy from '../lint/imports.json';
import {importRules} from '../lint/imports.ts';
import {cargoWorkspace} from './discovery-cargo.ts';
import {featureOf, parseSource, product} from './graph.ts';

type Reverse = Map<string, Set<string>>;

function closure(reverse: Reverse, name: string, allowed?: Set<string>) {
  const reached = new Set([name]);
  for (const node of reached) {
    for (const consumer of reverse.get(node)!) {
      if (!allowed || allowed.has(consumer)) reached.add(consumer);
    }
  }
  return reached;
}

function blastRadius(reverse: Reverse, names: Iterable<string>) {
  const ranking = Array.from(names, name => ({name, revTrans: closure(reverse, name).size - 1}));
  ranking.sort((a, b) => b.revTrans - a.revTrans || (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  const mid = Math.floor(ranking.length / 2);
  const median = ranking.length ? (ranking[mid].revTrans + ranking[ranking.length - 1 - mid].revTrans) / 2 : 0;
  return {max: ranking[0]?.revTrans ?? 0, median, ranking};
}

function rustHealth(root: string) {
  const {packages, directories} = cargoWorkspace(root, []);
  const libraries = ['lib', 'rlib', 'dylib', 'cdylib', 'staticlib', 'proc-macro'];
  const implementations = new Set<string>();
  const reverse: Reverse = new Map();
  for (const {name, targets} of packages.values()) {
    reverse.set(name, new Set());
    if (!/^omgui-.*-api$/.test(name) && name !== 'omgui-app-node' && name !== 'omgui-ci-features' &&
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
  const {max, median, ranking} = blastRadius(reverse, packages.keys());
  const crates = ranking.map(row => ({...row, estimatedCratesRebuiltOnPrivateEdit: row.revTrans + 1}));
  return {implementationEdges, max, median, crates};
}

function featureCycles(reverse: Reverse, features: Set<string>) {
  const reached = new Map<string, Set<string>>();
  for (const name of features) reached.set(name, closure(reverse, name, features));
  const cycles: string[][] = [];
  for (const [name, consumers] of reached) {
    const component = [...consumers].filter(other => reached.get(other)?.has(name));
    for (const member of component) reached.delete(member);
    if (component.length > 1) cycles.push(component.sort());
  }
  return cycles.sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0);
}

function desktopModule(path: string) {
  return featureOf(path) ?? path.split('/', 2).join('/');
}

function typescriptHealth(root: string) {
  const paths = globSync('desktop/{app,ui,features}/**/*', {cwd: root}).map(path => path.replaceAll('\\', '/')).filter(product);
  const {sources, check, observed} = importRules(root, paths, policy);
  const features = new Set<string>();
  const reverse: Reverse = new Map();
  for (const path of sources.keys()) {
    const feature = featureOf(path);
    if (feature) features.add(feature);
    const name = feature ?? desktopModule(path);
    if (!reverse.has(name)) reverse.set(name, new Set());
    check(parseSource(root, path), []);
  }
  for (const [from, dependencies] of observed) {
    const consumer = desktopModule(from);
    for (const to of dependencies) {
      const dependency = desktopModule(to);
      if (dependency !== consumer) reverse.get(dependency)?.add(consumer);
    }
  }
  const cycles = featureCycles(reverse, features);
  const {max, median, ranking} = blastRadius(reverse, features);
  return {featureCycleCount: cycles.length, cycles, max, median, features: ranking};
}

export function graphHealth(root: string) {
  return {rust: rustHealth(root), typescript: typescriptHealth(root)};
}
