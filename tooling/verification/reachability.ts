import {readFileSync} from 'node:fs';
import {join, posix} from 'node:path';
import type {Catalog} from './catalog.ts';
import {git} from './discovery-git.ts';
import type {Inventory} from './inventory.ts';

function windowsRelevant({root, files}: Inventory, paths: string[], base: string) {
  if (paths.some(path => /win32|windows[^/]*$|(?:^|\/)windows\/|(?:^|\/)Cargo\.(?:toml|lock)$/i.test(path))) return true;
  const candidates = paths.filter(path => /\.(?:rs|toml)$/.test(path));
  const relevant = /\bcfg(?:_attr)?\s*!?\s*\([^;\]{}]*\b(?:windows|unix|target_os|target_family)\b|^\s*\[target\.\s*['"]cfg\(|\b(?:std::os::(?:unix|windows)\b|(?:libc|windows(?:_sys)?)::)/m;
  if (candidates.some(path => files.has(path) && relevant.test(readFileSync(join(root, path), 'utf8')))) return true;
  if (!base || !candidates.length) return false;
  const previous = new Set(git(root, 'ls-tree', '-rz', '--name-only', base).split('\0'));
  return candidates.some(path => previous.has(path) && relevant.test(git(root, 'show', `${base}:${path}`)));
}

export function reachability(raw: Inventory, paths: string[], base: string, catalog: Catalog) {
  const graph = new Map<string, Set<string>>();
  function edge(input: string, node: string) {
    const next = graph.get(input);
    if (next) next.add(node);
    else graph.set(input, new Set([node]));
  }
  const {rust} = raw;
  const windows = windowsRelevant(raw, paths, base);
  const changes = new Set(paths);
  const dirs = new Set<string>();
  for (const path of paths) {
    for (let dir = posix.dirname(path); dir !== '.' && !dirs.has(dir); dir = posix.dirname(dir)) dirs.add(dir);
  }
  const external = new Set<string>();
  for (const {pkg, directory, dev} of rust.dependencies) {
    const dep = rust.directories.get(directory);
    const from = dep ? `cargo:${dep}` : `${directory}/`;
    if (!dep) external.add(from);
    edge(from, `cargo:${pkg}`);
    if (!dev) edge(dep ? `build:${dep}` : from, `build:${pkg}`);
  }
  for (const [bin, pkg] of rust.helpers) edge(`cargo:${bin}`, `cargo:${pkg}`);
  for (const pkg of rust.daemon) edge('job:go', `cargo:${pkg}`);
  const addon = rust.directories.get('desktop/addon');
  if (addon) edge(`build:${addon}`, 'job:addon');
  for (const pkg of rust.directories.values()) {
    edge('job:rust', `cargo:${pkg}`);
    if (windows) edge(`cargo:${pkg}`, `windows:cargo:${pkg}`);
  }
  for (const [file, refs] of rust.references) {
    const pkg = rust.owner(file)!;
    for (const ref of refs) {
      const input = ref.replace(/\/$/, '');
      if (!changes.has(input) && !dirs.has(input)) continue;
      if (dirs.has(input)) external.add(`${input}/`);
      edge(dirs.has(input) ? `${input}/` : input, `cargo:${pkg}`);
      edge(dirs.has(input) ? `${input}/` : input, `build:${pkg}`);
    }
  }
  for (const path of paths) {
    edge(path, 'job:lint');
    if (/^(?:\.github\/|tooling\/|\.(?:cargo|config)\/|Cargo\.(?:toml|lock)$|rust-toolchain[^/]*$|go\.(?:work[^/]*|mod|sum)$|package[^/]*\.json$|omgui-dev$|\.gitattributes$)/.test(path)) edge(path, 'job:global');
    if (/^desktop\/package[^/]*\.json$/.test(path)) {
      edge(path, 'job:desktop');
      edge(path, 'job:theme');
    }
    if (path.startsWith('crates/omgui-theme/')) edge(path, 'job:theme');
    if (/^netd\/|\.go$|(?:^|\/)go\.(mod|sum)$/.test(path)) edge(path, 'job:go');
    if (/\.(?:[cm]?ts|tsx)$/.test(path)) edge(path, 'job:typecheck');
    if (/^desktop\/tsconfig[^/]*\.json$/.test(path)) {
      for (const job of ['typecheck', 'units', 'bundle']) edge(path, `job:${job}`);
    }
    const manifest = /(?:^|\/)Cargo\.(toml|lock)$/.test(path);
    const owner = rust.owner(path);
    if (manifest || /(?:^|\/)build\.rs$/.test(path) || (!owner && /^(?:crates\/)|\.rs$/.test(path))) edge(path, 'job:rust');
    if (addon && manifest) edge(path, 'job:addon');
    if (/^desktop\/(?:addon\/test\.mjs|features\/[^/]+\/native\/[^/]+\.test\.mjs)$/.test(path)) continue;
    if (path.startsWith('desktop/addon/')) edge(path, 'job:addon');
    if (owner && path !== 'desktop/addon/build.mjs') {
      edge(path, `cargo:${owner}`);
      edge(path, `build:${owner}`);
    }
  }
  const files = new Set(paths);
  for (const [input, consumers] of catalog.graph.reverse) {
    for (const file of consumers) {
      edge(input, file);
      files.add(file);
    }
  }
  for (const file of files) {
    for (let i = file.indexOf('/'); i !== -1; i = file.indexOf('/', i + 1)) {
      const dir = file.slice(0, i + 1);
      if (file !== dir && (catalog.graph.reverse.has(dir) || external.has(dir))) edge(file, dir);
    }
    if (/^desktop\/build\//.test(file) && !file.endsWith('.test.mjs')) edge(file, 'job:bundle');
    const product = /^desktop\/(?:app\/|ui\/|assets\/|features\/([^/]+)\/(?!native\/|verify\/))/.exec(file);
    if (!product || /\/(?:__tests__|tests?|__fixtures__|fixtures)\/|(?:^|[/._-])(?:test|spec)\.(?:[cm]?[jt]s|[jt]sx)$/i.test(file)) continue;
    edge(file, 'job:bundle');
    if (product[1]) edge(file, `feature:${product[1]}`);
    else if (changes.has(file)) edge(file, 'job:runtime');
  }
  edge('job:desktop', 'job:typecheck');
  edge('job:desktop', 'job:bundle');
  for (const check of catalog.checks) {
    if (check.tier === 'static') continue;
    edge('job:desktop', check.file);
    if (check.tier === 'unit') edge('job:units', check.file);
    if (check.tier === 'native' || check.addonCanary) edge('job:addon', check.file);
    if (check.tier === 'runtime' || check.tier === 'lifecycle') {
      edge('job:runtime', check.file);
      edge(`feature:${check.file.split('/')[2]}`, check.file);
    }
  }
  return graph;
}
