import {createHash} from 'node:crypto';
import {mkdtempSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {discover, isNativeTestFile, select} from './catalog.ts';
import type {Catalog} from './catalog.ts';
import {cargoWorkspace} from './discovery-cargo.ts';
import type {Workspace} from './discovery-cargo.ts';
import {git, snapshot, tree} from './discovery-git.ts';
import {consumersOf, inputMatcher, inputsOf, product} from './graph.ts';
import {platformSensitive} from './platform-sensitive.ts';
import {platforms} from './platforms.ts';

interface RustJob {packages: string[] | 'all'; netd: boolean; stub: boolean; omp: boolean}

interface DesktopJob {
  os: string;
  platform: string;
  typecheck: boolean;
  units: boolean;
  unit_files: string[];
  bundle: boolean;
  packaged: boolean;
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
  formal: boolean;
  go: string[];
  rust: Record<string, RustJob>;
  desktop: DesktopJob[];
  jobs: Record<string, {key: string}>;
}

export interface Analysis {
  plan: Plan;
  paths: string[];
  catalog: Catalog;
  windows: boolean;
}

type Event = {name: string; ref: string};

const addonDir = 'desktop/addon';
const desktopManifest = /^desktop\/package[^/]*\.json$/;
const rootInput = /^(?:Cargo\.(?:toml|lock)$|rust-toolchain[^/]*$|go\.(?:work[^/]*|mod|sum)$|package[^/]*\.json$|\.gitattributes$|\.(?:cargo|config)\/)/;
export const lintOnly = /^(?:tooling\/lint\/(?!imports\.ts$)|\.github\/ci\/lint-(?:exceptions|fixtures)\.json$)/;
const fullInput = (path: string) => /^(?:\.github|tooling)\//.test(path) && !lintOnly.test(path);
const cargoManifest = /(?:^|\/)Cargo\.(?:toml|lock)$/;
const rustBuildInput = /(?:^|\/)build\.rs$/;
const goInput = /^(?:netd\/)|(?:\.go|(?:^|\/)go\.(?:mod|sum))$/;
const themeInput = /^(?:crates\/omgui-theme\/|desktop\/package[^/]*\.json$)/;
const formalInput = /^(?:formal\/|crates\/omgui-(?:trust\/src\/|p2p\/src\/node\.rs$|bus\/src\/journal\.rs$|app\/src\/session\.rs$))/;
const tsFile = /\.(?:[cm]?ts|tsx)$/;
const desktopConfig = /^desktop\/tsconfig[^/]*\.json$/;
const packagedInput = /^desktop\/build\/(?:packaged-security|production-fuses|windows-version)/;
const rustInput = (path: string) => path.endsWith('.rs') || path.startsWith('crates/');
const bundleInput = (path: string) => product(path) || (/^desktop\/build\//.test(path) && !path.endsWith('.test.mjs')) || desktopConfig.test(path);

export function staticJobs(paths: string[], full = paths.some(path => fullInput(path) || rootInput.test(path))) {
  return {
    lint: full || paths.length > 0,
    theme: full || paths.some(path => themeInput.test(path)),
    formal: full || paths.some(path => formalInput.test(path)),
  };
}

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

export function requirements(cargo: Workspace, names: string[] | 'all'): RustJob {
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

export function selectRust(cargo: Workspace, paths: string[], full: boolean, reasons: string[]) {
  if (!cargo.packages.size) return;
  if (full) return requirements(cargo, 'all');
  const buildChange = paths.find(path => cargoManifest.test(path) || rustBuildInput.test(path) || (rustInput(path) && !cargo.owner(path)));
  if (buildChange) {
    reasons.push(`Full Rust workspace: ${buildChange}`);
    return requirements(cargo, 'all');
  }
  const affected = new Set<string>();
  for (const path of paths) {
    if (isNativeTestFile(path) || path === `${addonDir}/build.mjs`) continue;
    const name = cargo.owner(path);
    if (name) affected.add(name);
  }
  for (const pkg of cargo.packages.values()) {
    if (affected.has(pkg.name)) continue;
    const inputs = inputMatcher(pkg.inputs);
    if (paths.some(path => inputs(path) || (pkg.netd && goInput.test(path)) ||
      pkg.dependencies.some(dep => !cargo.directories.has(dep.directory) && path.startsWith(`${dep.directory}/`)))) {
      affected.add(pkg.name);
    }
  }
  for (const name of affected) for (const consumer of cargo.reverse.get(name) ?? []) affected.add(consumer);
  if (affected.size) return requirements(cargo, [...affected].sort());
}

export function plan(root: string, base: string, head: string, event: Event): Plan {
  return analyze(root, base, head, event).plan;
}

export function analyze(root: string, base: string, head: string, event: Event): Analysis {
  root = resolve(root);
  const commit = revision(root, head);
  const files = tree(root, commit);
  const reasons: string[] = [];
  let paths: string[] = [];
  let resolvedBase = '';
  if (!base || /^0+$/.test(base)) {
    reasons.push('No base revision');
  } else {
    try {
      const from = revision(root, base);
      paths = git(root, 'diff', '--no-renames', '--no-ext-diff', '--no-textconv', '--name-only', '-z', from, commit, '--')
        .split('\0').filter(Boolean);
      resolvedBase = from;
    } catch {
      reasons.push('Diff unavailable');
    }
  }
  if (event.name === 'push' && event.ref === 'refs/heads/main') reasons.push('Push to main');
  if (event.name === 'workflow_dispatch') reasons.push('Manual dispatch');
  if (event.name === 'schedule') reasons.push('Scheduled run');
  if (event.name === 'release' || event.ref.startsWith('refs/tags/')) reasons.push('Release');
  const globalChange = paths.find(path => fullInput(path) || rootInput.test(path));
  if (globalChange) reasons.push(`Global input: ${globalChange}`);
  const full = reasons.length > 0;
  const windows = full || event.name === 'merge_group' || platformSensitive(root, paths, resolvedBase, commit);
  const selectedPlatforms = windows ? platforms : platforms.filter(({platform}) => platform !== 'windows');
  const temp = mkdtempSync(join(tmpdir(), 'omgui-plan-'));
  try {
    snapshot(root, files, temp);
    const catalog = discover(temp);
    const cargo = cargoWorkspace(temp, files.keys(), temp, paths);
    const rust: Plan['rust'] = {};
    const rustJob = selectRust(cargo, paths, full, reasons);
    const desktopFull = full || paths.some(path => desktopManifest.test(path));
    const addon = cargo.directories.get(addonDir);
    const addonPackages = addon ? [addon, ...['omgui-app', 'omgui-project-files'].filter(name => cargo.packages.has(name))] : [];
    const addonInputs = buildInputs(cargo, cargo.closure(addonPackages, false), false);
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
    const typecheck = paths.some(path => !lintOnly.test(path) && (tsFile.test(path) || desktopConfig.test(path)));
    const inputs = [...reached];
    const bundle = inputs.some(bundleInput);
    const stageRelease = desktopFull || inputs.some(path =>
      packagedInput.test(path) || (path.startsWith('desktop/app/host/') && product(path)));
    const desktop: DesktopJob[] = [];
    const {lint, theme, formal} = staticJobs(paths, full);
    const go = full || paths.some(path => goInput.test(path)) ? selectedPlatforms.map(({os}) => os) : [];
    const jobs: Plan['jobs'] = {};

    function key(job: string, entry: unknown, includes: (path: string) => boolean) {
      const hash = createHash('sha256').update(JSON.stringify([job, entry]));
      for (const [path, {mode, object}] of files) {
        if (fullInput(path) || rootInput.test(path) || desktopManifest.test(path) || includes(path)) {
          hash.update(`\0${mode} ${object}\t${path}`);
        }
      }
      jobs[job] = {key: hash.digest('hex')};
    }

    if (lint) key('lint', lint, () => true);
    if (theme) key('theme', theme, path => themeInput.test(path));
    if (formal) key('formal', formal, path => formalInput.test(path));
    for (const os of go) key(`go:${os}`, os, path => goInput.test(path));
    if (rustJob) {
      const compiled = new Set(rustJob.packages === 'all' ? cargo.packages.keys() : rustJob.packages);
      if (cargo.packages.has('omgui-ci-features')) compiled.add('omgui-ci-features');
      if (rustJob.stub && cargo.packages.has('omgui-sandbox-stub')) compiled.add('omgui-sandbox-stub');
      const closure = cargo.closure(compiled, true);
      const inputs = buildInputs(cargo, closure, true);
      const includes = (path: string) => inputs(path) || cargoManifest.test(path) ||
        (rustJob.netd && goInput.test(path)) || (rustJob.packages === 'all' && rustInput(path));
      for (const {os} of selectedPlatforms) {
        rust[os] = rustJob;
        key(`rust:${os}`, rustJob, includes);
      }
    }

    const editedNative = paths.length === 1 && isNativeTestFile(paths[0]) && files.has(paths[0]) &&
      [...reached].every(file => !isNativeTestFile(file) || file === paths[0]) ? paths[0] : undefined;
    const fullNative = desktopFull || addonChanged || (!editedNative && ([...reached].some(isNativeTestFile)));
    const products = paths.filter(product);
    const productRuntime = !desktopFull && products.length ?
      select(catalog, {tiers: ['runtime', 'lifecycle'], affected: products}).map(check => check.file) : [];
    for (const file of productRuntime) reached.add(file);
    for (const {platform, os, node: platformId} of selectedPlatforms) {
      const nativeChecks = select(catalog, {tiers: ['native'], platform: platformId});
      const native = fullNative ? 'full' : editedNative && nativeChecks.some(check => check.file === editedNative)
        ? editedNative.slice('desktop/'.length) : 'none';
      const runtimeFiles = select(catalog, {tiers: ['runtime', 'lifecycle'], platform: platformId})
        .filter(check => desktopFull || reached.has(check.file) || (addonChanged && check.addonCanary)).map(check => check.file).sort();
      const smoke = runtimeFiles.length > 0;
      const packaged = stageRelease && (platform === 'linux' || platform === 'windows');
      const row: DesktopJob = {
        os, platform, typecheck: desktopFull || (platform === 'linux' && typecheck), units, unit_files: unitFiles,
        bundle: packaged || desktopFull || smoke || (platform !== 'macos' && bundle), packaged, addon: smoke || native !== 'none',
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
      key(`desktop:${platform}`, row, path => matches(path) || (packaged && (rustInput(path) || goInput.test(path))) ||
        ((row.addon || packaged) && (addonInputs(path) || addonPath(path) || cargoManifest.test(path))) ||
        ((row.units || row.typecheck) && desktopConfig.test(path)));
    }
    if (!reasons.length) reasons.push(paths.length ? `${paths.length} changed paths` : 'No changed paths');
    const plan: Plan = {full, reasons, lint, theme, formal, go, rust, desktop, jobs};
    return {plan, paths, catalog, windows};
  } finally {
    rmSync(temp, {recursive: true, force: true});
  }
}

export function summary(result: Plan) {
  return [
    '### Verification plan', '', ...result.reasons.map(reason => `- ${reason.replace(/[\r\n]/g, ' ')}`), '',
    '| Job | Checks |', '| --- | --- |',
    ...(result.lint ? ['| Lint | Repository |'] : []),
    ...(result.theme ? ['| Theme | Generated tokens |'] : []),
    ...(result.formal ? ['| Formal | TLA+ and Lean models |'] : []),
    ...result.go.map(os => `| Go (${os}) | Daemon |`),
    ...Object.entries(result.rust).map(([os, entry]) => `| Rust (${os}) | ${entry.packages === 'all' ? 'Workspace' : entry.packages.join(', ')} |`),
    ...result.desktop.map(row => `| Desktop (${row.platform}) | ${[
      row.typecheck && 'typecheck', row.units && (row.unit_files.length ? `${row.unit_files.length} unit files` : 'all units'),
      row.bundle && 'bundle', row.packaged && 'packaged security', row.native !== 'none' && `native: ${row.native}`,
      row.smoke && `${row.runtime_files.length} runtime files`,
    ].filter(Boolean).join(', ').replaceAll('|', '&#124;')} |`), '',
  ].join('\n');
}

