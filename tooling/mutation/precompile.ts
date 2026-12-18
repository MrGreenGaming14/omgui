import {execFileSync} from 'node:child_process';
import {existsSync, mkdirSync, readFileSync, writeFileSync} from 'node:fs';
import {dirname, join, relative, resolve, sep} from 'node:path';
import {fileURLToPath} from 'node:url';
import {cargoWorkspace} from '../verification/discovery-cargo.ts';
import type {Workspace} from '../verification/discovery-cargo.ts';
import {git} from '../verification/discovery-git.ts';
import {python} from '../verification/platforms.ts';
import {language} from './discover.ts';
import {rustPackages, rustSuites} from './run.ts';

export interface RuntimeArchive {
  stub?: boolean;
  netd?: boolean;
}

export interface PrecompilePlan {
  packages: string[];
  stub: boolean;
  netd: boolean;
}

const stubPackage = 'omgui-sandbox-stub';
const daemon = fileURLToPath(new URL('../../.github/ci/ci_go.py', import.meta.url));

export function goPrewarmFiles(files: Iterable<string>) {
  const selected = new Set<string>();
  for (const file of files) {
    if (language(file) === 'go') selected.add(file);
  }
  return [...selected].sort();
}

export function runtimeArchive(
  archive = process.env.OMGUI_MUTATION_RUNTIME,
  target?: string,
  changed: Iterable<string> = [],
): RuntimeArchive {
  const exe = process.platform === 'win32' ? '.exe' : '';
  const manifest = archive ? join(archive, 'plan.json') : '';
  if (manifest && existsSync(manifest)) {
    const plan = JSON.parse(readFileSync(manifest, 'utf8'));
    return {
      stub: Boolean(plan.stub) && existsSync(join(archive!, `${stubPackage}${exe}`)),
      netd: Boolean(plan.netd) && existsSync(join(archive!, `omgui-netd${exe}`)),
    };
  }
  if (!target) return {};
  const paths = [...changed];
  const cargoChanged = paths.some(path => /(?:^|\/)Cargo\.(?:toml|lock)$/.test(path));
  const goChanged = paths.some(path => /^(?:netd\/)|(?:\.go|(?:^|\/)go\.(?:mod|sum|work(?:\.sum)?))$/.test(path));
  return {
    stub: !cargoChanged && existsSync(join(target, 'ci', `${stubPackage}${exe}`)),
    netd: !goChanged && existsSync(join(target, 'backend-runtime', `omgui-netd${exe}`)),
  };
}

export function precompilePlan(cargo: Workspace, files: Iterable<string>, runtime: RuntimeArchive = {}): PrecompilePlan {
  const names = new Set<string>();
  const stubDeps = cargo.packages.has(stubPackage) ? cargo.closure([stubPackage], false) : new Set<string>();
  let needStub = false;
  let affectsStub = false;
  let needNetd = false;
  for (const file of files) {
    if (language(file) !== 'rust') continue;
    for (const {job, checks} of rustSuites(cargo, file)) {
      names.add(checks[0]);
      needStub ||= job.stub;
      needNetd ||= job.netd;
      if (job.stub) {
        const owner = cargo.owner(file);
        if (owner !== undefined && stubDeps.has(owner)) affectsStub = true;
      }
    }
  }
  return {
    packages: rustPackages(cargo, names),
    stub: needStub && (!runtime.stub || affectsStub),
    netd: needNetd && !runtime.netd,
  };
}

export function precompile(root: string, baseRef: string) {
  const base = git(root, 'merge-base', baseRef, 'HEAD').trim();
  const untracked = git(root, 'ls-files', '--others', '--exclude-standard', '-z', '--', ':!desktop/node_modules').split('\0').filter(Boolean);
  const paths = [...git(root, 'ls-files', '-z').split('\0').filter(Boolean), ...untracked];
  const cargo = cargoWorkspace(root, paths);
  const changed = [...new Set([
    ...git(root, 'diff', '--name-only', '-z', '--diff-filter=AMRT', base, '--').split('\0').filter(Boolean),
    ...untracked,
  ])];
  const target = resolve(root, process.env.OMGUI_MUTATION_TARGET || process.env.CARGO_TARGET_DIR || 'target');
  const plan = precompilePlan(cargo, changed, runtimeArchive(process.env.OMGUI_MUTATION_RUNTIME, target, changed));
  const options = {cwd: root, stdio: 'inherit', env: {...process.env, CARGO_TARGET_DIR: target, CARGO_BUILD_BUILD_DIR: target}} as const;
  if (plan.packages.length) {
    const output = execFileSync('cargo', [
      'test', '--locked', '--profile', 'ci', '--no-run', '--message-format=json-render-diagnostics', ...plan.packages,
    ], {...options, stdio: ['ignore', 'pipe', 'inherit'], encoding: 'utf8', maxBuffer: 32 * 1024 * 1024});
    const features = new Map<string, string[]>();
    for (const line of output.trimEnd().split('\n')) {
      const artifact = JSON.parse(line);
      if (artifact.reason !== 'compiler-artifact' || !artifact.features.length) continue;
      const name = cargo.owner(relative(root, artifact.target.src_path).split(sep).join('/'));
      if (name) features.set(name, artifact.features);
    }
    writeFileSync(join(target, 'mutation-features.json'), JSON.stringify(Object.fromEntries(features)));
  }
  if (plan.stub) execFileSync('cargo', ['build', '--locked', '--profile', 'ci', '-p', stubPackage], options);
  if (plan.netd) {
    const exe = process.platform === 'win32' ? '.exe' : '';
    const netd = join(target, 'backend-runtime', `omgui-netd${exe}`);
    mkdirSync(dirname(netd), {recursive: true});
    execFileSync('go', ['build', '-C', 'netd', '-buildvcs=false', '-tags', 'omgui_netd_test', '-o', netd, './cmd/omgui-netd'], options);
  }
  const goFiles = goPrewarmFiles(changed);
  if (goFiles.length) {
    execFileSync(python, [daemon, 'prewarm', ...goFiles], {cwd: root, stdio: 'inherit', env: process.env});
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  precompile(fileURLToPath(new URL('../../', import.meta.url)), process.argv[2]);
}
