import {readFileSync, statSync} from 'node:fs';
import {join, posix} from 'node:path';
import ts from 'typescript';
import {references} from '../lint/imports.ts';

const source = /\.(?:[cm]?[jt]s|[jt]sx)$/;
const test = /(?:^|[/.])test\.(?:[cm]?[jt]s|[jt]sx)$/;
const extensions = ['.ts', '.tsx', '.d.ts', '.mts', '.cts', '.js', '.jsx', '.mjs', '.cjs', '.json', '.css'];
const substitutions: Record<string, string[]> = {
  '.js': ['.ts', '.tsx', '.d.ts', '.js'],
  '.jsx': ['.tsx', '.ts', '.d.ts', '.jsx'],
  '.mjs': ['.mts', '.d.mts', '.mjs'],
  '.cjs': ['.cts', '.d.cts', '.cjs'],
};
const driver = 'tooling/driver/run.mjs';

export interface Graph {
  reverse: Map<string, Set<string>>;
  dependencies: Record<string, string[]>;
}

export function featureOf(path: string) {
  return /^desktop\/features\/([^/]+)\//.exec(path)?.[1];
}

export function product(path: string) {
  return /^(?:desktop\/(?:app|ui|assets)\/|desktop\/features\/[^/]+\/(?!native\/|verify\/))/.test(path)
    && !test.test(path) && !/\/(?:__tests__|__fixtures__|tests?|fixtures)\//.test(path);
}

export function parseSource(root: string, path: string) {
  return ts.createSourceFile(path, readFileSync(join(root, path), 'utf8'), ts.ScriptTarget.Latest);
}

export function importGraph(root: string, files: Set<string>, features: string[], scenarios: Map<string, ts.SourceFile>): Graph {
  const reverse = new Map<string, Set<string>>();
  const direct = new Map(features.map(feature => [feature, new Set<string>()]));
  const pending = new Set([...files].filter(path => source.test(path)));
  const stats = new Map<string, number>();

  function kind(path: string) {
    if (files.has(path)) return 1;
    const cached = stats.get(path);
    if (cached !== undefined) return cached;
    const stat = statSync(join(root, path), {throwIfNoEntry: false});
    const value = stat?.isFile() ? 1 : stat?.isDirectory() ? 2 : 0;
    stats.set(path, value);
    return value;
  }

  function edge(from: string, input: string) {
    const consumers = reverse.get(input);
    if (consumers) consumers.add(from);
    else reverse.set(input, new Set([from]));
    if (product(from) && product(input)) {
      const owner = featureOf(from);
      const dependency = featureOf(input);
      if (owner && dependency && owner !== dependency && direct.has(dependency)) direct.get(owner)?.add(dependency);
    }
  }

  function resolve(from: string, specifier: string, url: boolean) {
    let relative = specifier.split(/[?#]/, 1)[0];
    if (url) {
      if (/^(?:[a-z][\w+.-]*:|\/)/i.test(specifier)) return [];
      try {
        relative = decodeURIComponent(relative);
      } catch (error) {
        if (!(error instanceof URIError)) throw error;
        return [];
      }
      if (!relative) return [];
    } else if (!/^\.{1,2}(?:\/|$)/.test(relative)) return [];
    const path = posix.normalize(posix.join(posix.dirname(from), relative)).replace(/\/$/, '');
    if (!path || path === '.' || path === '..' || path.startsWith('../')) return [];
    if (url) {
      if (relative.endsWith('/') || kind(path) === 2) {
        return path.includes('/') && !from.startsWith(`${path}/`) ? [`${path}/`] : [];
      }
      return [path];
    }
    const extension = posix.extname(path);
    const stem = path.slice(0, path.length - extension.length);
    const candidates = substitutions[extension]?.map(ext => stem + ext) ?? (extension ? [path] : [path,
      ...extensions.map(ext => path + ext), ...extensions.map(ext => `${path}/index${ext}`),
    ]);
    const resolved = candidates.findIndex(candidate => kind(candidate) === 1);
    return resolved === -1 ? candidates : candidates.slice(0, resolved + 1);
  }

  for (const path of scenarios.keys()) edge(path, driver);
  if (scenarios.size && kind(driver) === 1) pending.add(driver);
  for (const from of pending) {
    const file = scenarios.get(from) ?? parseSource(root, from);
    references(file, (_line, specifier, _typeOnly, url) => {
      for (const input of resolve(from, specifier, url)) {
        edge(from, input);
        if (source.test(input) && !/\/(?:node_modules|dist)\//.test(input) && !pending.has(input) && kind(input) === 1) {
          pending.add(input);
        }
      }
    });
  }
  return {reverse, dependencies: Object.fromEntries([...direct].map(([feature, deps]) => [feature, [...deps].sort()]))};
}

export function consumersOf(graph: Graph, path: string) {
  const seen = new Set([path]);
  for (const file of seen) {
    for (const consumer of graph.reverse.get(file) ?? []) seen.add(consumer);
    for (let slash = file.indexOf('/'); slash !== -1; slash = file.indexOf('/', slash + 1)) {
      for (const consumer of graph.reverse.get(file.slice(0, slash + 1)) ?? []) seen.add(consumer);
    }
  }
  return seen;
}
