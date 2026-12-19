import {globSync, readFileSync, unlinkSync, writeFileSync} from 'node:fs';
import {join, relative} from 'node:path';
import {fileURLToPath} from 'node:url';
import ts from 'typescript';
import {references} from './imports.ts';

import {assertProjectReference} from './projectReferences.ts';

const root = fileURLToPath(new URL('../../desktop/', import.meta.url));
const write = process.argv.includes('--write');
const paths = globSync('{app,features,ui}/**/*.{ts,tsx,mts,cts}', {cwd: root}).map(path => path.replaceAll('\\', '/')).sort();
const imports = new Map(paths.map(path => [path, new Set<string>()]));
const options = {moduleResolution: ts.ModuleResolutionKind.Bundler, resolveJsonModule: true};
const cache = ts.createModuleResolutionCache(root, path => path, options);
for (const [path, dependencies] of imports) {
  if (path.endsWith('.json')) continue;
  const file = join(root, path);
  const source = ts.createSourceFile(path, readFileSync(file, 'utf8'), ts.ScriptTarget.Latest);
  references(source, (_, specifier, __, url) => {
    if (url || !specifier.startsWith('.')) return;
    const {resolvedModule} = ts.resolveModuleName(specifier, file, options, ts.sys, cache);
    if (!resolvedModule) return;
    const target = relative(root, resolvedModule.resolvedFileName).replaceAll('\\', '/');
    if (target.endsWith('.json') && /^(app|features|ui)\//.test(target) && !imports.has(target)) {
      imports.set(target, new Set());
    }
    if (imports.has(target)) dependencies.add(target);
  });
}

function project(path: string) {
  if (path.includes('.test.')) return 'tests';
  if (path.startsWith('app/shared/') || path === 'app/host/api.ts') return 'shared';
  if (path.startsWith('app/')) return 'app';
  if (path.startsWith('ui/')) return 'ui';
  const feature = path.split('/')[1];
  const contract = /\.d\.[cm]?ts$/.test(path) || /^features\/[^/]+\/(?:shared|renderer|host|native|verify)\/api\.ts$/.test(path);
  return `feature.${feature}${contract ? '.contracts' : ''}`;
}

const projects = new Map<string, {files: string[]; dependencies: Set<string>}>();
for (const [path, dependencies] of imports) {
  const name = project(path);
  let group = projects.get(name);
  if (!group) projects.set(name, group = {files: [], dependencies: new Set()});
  group.files.push(path);
  for (const target of dependencies) {
    const other = project(target);
    if (other === name) continue;
    assertProjectReference(name, other, path, target);
    group.dependencies.add(other);
  }
}

const existing = new Set(globSync('tsconfig.project.*.json', {cwd: root}));
function config(name: string) {
  return `tsconfig.project.${name}.json`;
}

function update(name: string, base: string, files: string[], dependencies: Iterable<string>) {
  const path = join(root, name);
  const references = [...dependencies].sort().map(dependency => ({path: `./${config(dependency)}`}));
  const text = JSON.stringify({extends: `./tsconfig.${base}.json`, files, references}, null, 2) + '\n';
  const present = existing.delete(name) || name === 'tsconfig.json';
  if (present && readFileSync(path, 'utf8').replaceAll('\r\n', '\n') === text) return;
  if (!write) throw new Error(`${name} is stale; run npm run typecheck:projects in desktop`);
  writeFileSync(path, text);
}

for (const [name, group] of projects) update(config(name), 'composite', group.files, group.dependencies);
update('tsconfig.json', 'base', [], projects.keys());
for (const name of existing) {
  if (!write) throw new Error(`${name} is obsolete; run npm run typecheck:projects in desktop`);
  unlinkSync(join(root, name));
}
