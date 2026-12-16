import {createHash} from 'node:crypto';
import {appendFileSync, mkdtempSync, readFileSync, rmSync, statSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {discover, isNativeTestFile, select} from './catalog.ts';
import {cargoWorkspace} from './discovery-cargo.ts';
import type {Workspace} from './discovery-cargo.ts';
import {git, snapshot, tree} from './discovery-git.ts';
import {consumersOf, inputMatcher, inputsOf, product} from './graph.ts';

interface RustJob {packages: string[] | 'all'; netd: boolean; stub: boolean; omp: boolean}

interface DesktopJob {
  os: string;
  platform: 'linux' | 'windows';
  typecheck: boolean;
  units: boolean;
  unit_files: string[];
  bundle: boolean;
  addon: boolean;
  check_addon: boolean;
  native: 'none' | 'full' | string;
  smoke: boolean;
  runtime_files: string[];
}

export interface Plan {
  full: boolean;
  reasons: string[];
  lint: boolean;
  theme: boolean;
  go: string[];
  rust: Record<string, RustJob>;
  desktop: DesktopJob[];
  jobs: Record<string, {key: string}>;
}

type Event = {name: string; ref: string};

const linux = 'ubuntu-24.04';
const windows = 'windows-latest';
const addonDir = 'desktop/addon';
const desktopManifest = /^desktop\/package[^/]*\.json$/;
const rootInput = /^(?:Cargo\.(?:toml|lock)$|rust-toolchain[^/]*$|go\.(?:work[^/]*|mod|sum)$|package[^/]*\.json$|omgui-dev$|\.gitattributes$|\.(?:cargo|config)\/)/;
const fullInput = /^(?:\.github|tooling)\//;
const cargoManifest = /(?:^|\/)Cargo\.(?:toml|lock)$/;
const rustBuildInput = /(?:^|\/)build\.rs$/;
const goInput = /^(?:netd\/)|(?:\.go|(?:^|\/)go\.(?:mod|sum))$/;
const themeInput = /^(?:crates\/omgui-theme\/|desktop\/package[^/]*\.json$)/;
const tsFile = /\.(?:[cm]?ts|tsx)$/;
const desktopConfig = /^desktop\/tsconfig[^/]*\.json$/;
const platformPath = /win32|windows[^/]*$|(?:^|\/)windows\//i;
const platformConditional = /\bcfg(?:_attr)?\s*!?\s*\([^;\]{}]*\b(?:windows|unix|target_os|target_family)\b|^\s*\[target\.\s*['"]cfg\(/m;
const platformApi = /\b(?:std::os::(?:windows|unix)\b|(?:windows(?:_sys)?|libc)::)/;
const rustInput = (path: string) => path.endsWith('.rs') || path.startsWith('crates/');
const bundleInput = (path: string) => product(path) || (/^desktop\/build\//.test(path) && !path.endsWith('.test.mjs')) || desktopConfig.test(path);

function revision(root: string, ref: string) {
  return git(root, 'rev-parse', '--verify', '--end-of-options', `${ref}^{commit}`).trim();
}

function buildInputs(cargo: Workspace, names: Set<string>, dev: boolean) {
  const inputs = new Set<string>();
  for (const name of names) {
    const pkg = cargo.packages.get(name)!;
    for (const path of pkg.inputs) inputs.add(path);
    for (const dep of pkg.dependencies) {
      if ((dev || dep.kind !== 'dev') && !cargo.directories.has(dep.directory)) inputs.add(`${dep.directory}/`);
    }
  }
  const matches = inputMatcher(inputs);
  return (path: string) => {
    const owner = cargo.owner(path);
    return (owner !== undefined && names.has(owner) && !isNativeTestFile(path)) || matches(path);
  };
}

function requirements(cargo: Workspace, names: string[] | 'all'): RustJob {
  const selected = names === 'all' ? cargo.packages.keys() : names;
  let omp = false;
  for (const name of selected) omp ||= cargo.packages.get(name)!.omp;
  let netd = false;
  let stub = false;
  for (const name of cargo.closure(names === 'all' ? cargo.packages.keys() : names, true)) {
    const pkg = cargo.packages.get(name)!;
    netd ||= pkg.netd;
    stub ||= pkg.stub;
  }
  return {packages: names, netd, stub, omp};
}

function selectRust(cargo: Workspace, paths: string[], full: boolean, reasons: string[]) {
  const rust: Record<string, RustJob> = {};
  if (!cargo.packages.size) return rust;
  const buildChange = paths.find(path => cargoManifest.test(path) || rustBuildInput.test(path) || (rustInput(path) && !cargo.owner(path)));
  const all = full || buildChange !== undefined;
  if (!full && buildChange) reasons.push(`Full Rust workspace: ${buildChange}`);
  const affected = new Set<string>();
  if (!all) {
    for (const path of paths) {
      if (isNativeTestFile(path) || path === `${addonDir}/build.mjs`) continue;
      const name = cargo.owner(path);
      if (name) affected.add(name);
    }
    for (const pkg of cargo.packages.values()) {
      const inputs = inputMatcher(pkg.inputs);
      if (paths.some(path => inputs(path) || (pkg.netd && goInput.test(path)) ||
        pkg.dependencies.some(dep => !cargo.directories.has(dep.directory) && path.startsWith(`${dep.directory}/`)))) {
        affected.add(pkg.name);
      }
    }
    for (const name of affected) for (const consumer of cargo.reverse.get(name) ?? []) affected.add(consumer);
  }
  if (all || affected.size) rust[linux] = requirements(cargo, all ? 'all' : [...affected].sort());
  return rust;
}

function windowsChanged(root: string, snapshotRoot: string, base: string, paths: string[]) {
  if (paths.some(path => cargoManifest.test(path) || platformPath.test(path))) return true;
  const candidates = paths.filter(path => /\.(?:rs|toml)$/.test(path));
  if (!candidates.length) return false;
  function conditional(dir: string, path: string) {
    const file = join(dir, path);
    if (!statSync(file, {throwIfNoEntry: false})?.isFile()) return false;
    const source = readFileSync(file, 'utf8');
    return platformConditional.test(source) || platformApi.test(source);
  }
  if (candidates.some(path => conditional(snapshotRoot, path))) return true;
  const previous = tree(root, base);
  const changed = new Set(candidates);
  for (const file of previous.keys()) if (!changed.has(file)) previous.delete(file);
  const before = join(snapshotRoot, '.plan-base');
  snapshot(root, previous, before);
  return candidates.some(path => conditional(before, path));
}

export function plan(root: string, base: string, head: string, event: Event): Plan {
  root = resolve(root);
  const commit = revision(root, head);
  const files = tree(root, commit);
  const reasons: string[] = [];
  let paths: string[] = [];
  let from = '';
  if (!base || /^0+$/.test(base)) {
    reasons.push('No base revision');
  } else {
    try {
      from = revision(root, base);
      paths = git(root, 'diff', '--no-renames', '--no-ext-diff', '--no-textconv', '--name-only', '-z', from, commit, '--')
        .split('\0').filter(Boolean);
    } catch {
      reasons.push('Diff unavailable');
    }
  }
  if (event.name === 'push' && event.ref === 'refs/heads/main') reasons.push('Push to main');
  if (event.name === 'workflow_dispatch') reasons.push('Manual dispatch');
  const globalChange = paths.find(path => fullInput.test(path) || rootInput.test(path));
  if (globalChange) reasons.push(`Global input: ${globalChange}`);
  const full = reasons.length > 0;
  const temp = mkdtempSync(join(tmpdir(), 'omgui-plan-'));
  try {
    snapshot(root, files, temp);
    const catalog = discover(temp);
    const cargo = cargoWorkspace(temp, files.keys(), temp, paths);
    const rust = selectRust(cargo, paths, full, reasons);
    if (rust[linux] && (full || windowsChanged(root, temp, from, paths))) rust[windows] = rust[linux];
    const desktopFull = full || paths.some(path => desktopManifest.test(path));
    const addon = cargo.directories.get(addonDir);
    const addonInputs = buildInputs(cargo, cargo.closure(addon ? [addon] : [], false), false);
    const addonPath = (path: string) => path.startsWith(`${addonDir}/`) && !isNativeTestFile(path);
    const addonChanged = paths.some(path => addonInputs(path) || addonPath(path) || (addon !== undefined && cargoManifest.test(path)));
    const graph = catalog.graph;
    const reached = new Set<string>();
    const unitRoots: string[] = [];
    const allUnits = select(catalog, {tiers: ['unit']}).map(check => check.file).sort();
    const unitSet = new Set(allUnits);
    for (const path of paths) {
      const consumers = consumersOf(graph, path);
      let unitInput = path.startsWith('desktop/') && !addonPath(path) && !isNativeTestFile(path);
      for (const file of consumers) {
        reached.add(file);
        unitInput ||= unitSet.has(file);
      }
      if (unitInput) unitRoots.push(path);
    }
    const allUnitFiles = desktopFull || paths.some(path => desktopConfig.test(path));
    const unitFiles = allUnitFiles ? [] : select(catalog, {tiers: ['unit'], affected: unitRoots}).map(check => check.file).sort();
    const units = allUnitFiles || unitFiles.length > 0;
    const typecheck = paths.some(path => tsFile.test(path) || desktopConfig.test(path));
    const bundle = [...reached].some(bundleInput);
    const desktop: DesktopJob[] = [];
    const lint = full || paths.length > 0;
    const theme = full || paths.some(path => themeInput.test(path));
    const go = full || paths.some(path => goInput.test(path)) ? [linux, windows] : [];
    const jobs: Plan['jobs'] = {};

    function key(job: string, entry: unknown, includes: (path: string) => boolean) {
      const hash = createHash('sha256').update(JSON.stringify([job, entry]));
      for (const [path, {mode, object}] of files) {
        if (fullInput.test(path) || rootInput.test(path) || desktopManifest.test(path) || includes(path)) {
          hash.update(`\0${mode} ${object}\t${path}`);
        }
      }
      jobs[job] = {key: hash.digest('hex')};
    }

    if (lint) key('lint', lint, () => true);
    if (theme) key('theme', theme, path => themeInput.test(path));
    for (const os of go) key(`go:${os}`, os, path => goInput.test(path));
    for (const [os, entry] of Object.entries(rust)) {
      const closure = cargo.closure(entry.packages === 'all' ? cargo.packages.keys() : entry.packages, true);
      const inputs = buildInputs(cargo, closure, true);
      key(`rust:${os}`, entry, path => inputs(path) || cargoManifest.test(path) ||
        (entry.netd && goInput.test(path)) || (entry.packages === 'all' && rustInput(path)));
    }

    const editedNative = paths.length === 1 && isNativeTestFile(paths[0]) && files.has(paths[0]) ? paths[0] : undefined;
    const fullNative = desktopFull || addonChanged || (!editedNative && ([...reached].some(isNativeTestFile)));
    const products = paths.filter(product);
    if (!desktopFull && products.length) {
      for (const check of select(catalog, {tiers: ['runtime', 'lifecycle'], affected: products})) reached.add(check.file);
    }
    for (const [platform, os, platformId] of [['linux', linux, 'linux'], ['windows', windows, 'win32']] as const) {
      const nativeChecks = select(catalog, {tiers: ['native'], platform: platformId});
      const native = fullNative ? 'full' : editedNative && nativeChecks.some(check => check.file === editedNative)
        ? editedNative.slice('desktop/'.length) : 'none';
      const runtimeFiles = select(catalog, {tiers: ['runtime', 'lifecycle'], platform: platformId})
        .filter(check => desktopFull || reached.has(check.file) || (addonChanged && check.addonCanary)).map(check => check.file).sort();
      const smoke = runtimeFiles.length > 0;
      const row: DesktopJob = {
        os, platform, typecheck: desktopFull || (platform === 'linux' && typecheck), units, unit_files: unitFiles,
        bundle: desktopFull || smoke || (platform === 'linux' && bundle), addon: smoke || native !== 'none',
        check_addon: false, native, smoke, runtime_files: runtimeFiles,
      };
      if (!row.typecheck && !units && !row.bundle && !row.addon) continue;
      row.check_addon = row.addon && !desktop.some(other => other.addon);
      desktop.push(row);
      const roots = [
        ...runtimeFiles,
        ...nativeChecks.filter(check => native === 'full' || check.file === `desktop/${native}`).map(check => check.file),
        ...(units ? (allUnitFiles ? allUnits : unitFiles) : []),
      ];
      if (row.bundle || row.typecheck) {
        for (const path of files.keys()) {
          if ((row.bundle && bundleInput(path)) || (row.typecheck && path.startsWith('desktop/') && tsFile.test(path))) roots.push(path);
        }
      }
      const matches = inputMatcher(inputsOf(graph, roots));
      key(`desktop:${platform}`, row, path => matches(path) || (row.addon &&
        (addonInputs(path) || addonPath(path) || cargoManifest.test(path))) ||
        ((row.units || row.typecheck) && desktopConfig.test(path)));
    }
    if (!reasons.length) reasons.push(paths.length ? `${paths.length} changed paths` : 'No changed paths');
    return {full, reasons, lint, theme, go, rust, desktop, jobs};
  } finally {
    rmSync(temp, {recursive: true, force: true});
  }
}

function summary(result: Plan) {
  return [
    '### Verification plan', '', ...result.reasons.map(reason => `- ${reason.replace(/[\r\n]/g, ' ')}`), '',
    '| Job | Checks |', '| --- | --- |',
    ...(result.lint ? ['| Lint | Repository |'] : []),
    ...(result.theme ? ['| Theme | Generated tokens |'] : []),
    ...result.go.map(os => `| Go (${os}) | Daemon |`),
    ...Object.entries(result.rust).map(([os, entry]) => `| Rust (${os}) | ${entry.packages === 'all' ? 'Workspace' : entry.packages.join(', ')} |`),
    ...result.desktop.map(row => `| Desktop (${row.platform}) | ${[
      row.typecheck && 'typecheck', row.units && (row.unit_files.length ? `${row.unit_files.length} unit files` : 'all units'),
      row.bundle && 'bundle', row.native !== 'none' && `native: ${row.native}`, row.smoke && `${row.runtime_files.length} runtime files`,
    ].filter(Boolean).join(', ').replaceAll('|', '&#124;')} |`), '',
  ].join('\n');
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [base, head] = process.argv.slice(2);
  if (base === undefined || !head) throw new Error('Usage: plan.ts <base> <head>');
  const result = plan(fileURLToPath(new URL('../../', import.meta.url)), base, head, {
    name: process.env.GITHUB_EVENT_NAME ?? 'pull_request', ref: process.env.GITHUB_REF ?? '',
  });
  const markdown = summary(result);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${markdown}\n`);
  else process.stderr.write(`${markdown}\n`);
  process.stdout.write(`${JSON.stringify(result)}\n`);
}
