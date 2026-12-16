import {execFileSync, spawnSync} from 'node:child_process';
import {constants, copyFileSync, existsSync, lstatSync, mkdirSync, readFileSync, realpathSync, symlinkSync, writeFileSync} from 'node:fs';
import {dirname, join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {discover, select} from '../verification/catalog.ts';
import type {Catalog} from '../verification/catalog.ts';
import {cargoWorkspace} from '../verification/discovery-cargo.ts';
import type {Workspace} from '../verification/discovery-cargo.ts';
import {optimize} from '../verification/optimize.ts';
import {selectRust} from '../verification/plan.ts';
import {timings} from '../verification/result-state.ts';
import {hash, language} from './discover.ts';
import type {Mutant} from './discover.ts';

const runner = fileURLToPath(new URL('../verification/result-tests.ts', import.meta.url));
const daemon = fileURLToPath(new URL('../../.github/ci/ci_go.py', import.meta.url));
const budget = {prMs: 120_000, fileMs: 45_000, prCount: 12, fileCount: 4};

type Status = 'killed' | 'survived' | 'unviable';
interface Suite {
  checks: string[];
  costMs: number;
  run(baseline: boolean): Status;
}

function sandbox(root: string, work: string, paths: string[]) {
  const dirs = new Set<string>();
  for (const path of paths) {
    const input = join(root, path);
    const output = join(work, path);
    const stat = lstatSync(input, {throwIfNoEntry: false});
    if (!stat || stat.isDirectory()) continue;
    const dir = dirname(output);
    if (!dirs.has(dir)) {
      mkdirSync(dir, {recursive: true});
      dirs.add(dir);
    }
    if (!stat.isFile()) throw new Error(`Expected regular source file: ${path}`);
    copyFileSync(input, output, constants.COPYFILE_FICLONE);
  }
  const modules = join(root, 'desktop/node_modules');
  if (existsSync(modules)) symlinkSync(realpathSync(modules), join(work, 'desktop/node_modules'), 'junction');
}

export function exercise(root: string, work: string, paths: string[], files: Map<string, Buffer>, mutants: Mutant[]) {
  const suites = new Map<string, Suite>();
  const previous = timings(root);
  const env: NodeJS.ProcessEnv = {...process.env, NODE_TEST_CONTEXT: undefined, OMGUI_NODE_KEY_STORE: 'file',
    CARGO_TARGET_DIR: resolve(root, process.env.CARGO_TARGET_DIR ?? 'target/mutation')};
  const options = {cwd: work, env, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024} as const;
  let cargo: Workspace | undefined;
  let catalog: Catalog | undefined;
  const prepared = new Set<string>();
  function invoke(baseline: boolean, cmd: string, args: string[], cwd = work): Status {
    const result = spawnSync(cmd, args, {...options, cwd, timeout: 900_000});
    if (result.error) throw result.error;
    if (result.status === 0) return 'survived';
    const output = result.stdout + result.stderr;
    if (baseline) throw new Error(`Unmodified tests failed: ${cmd} ${args.join(' ')}\\n${output.slice(-4000)}`);
    if (cmd === 'cargo' && /test result: FAILED|error: test failed/.test(output)) return 'killed';
    if (cmd === 'python3' && /^--- FAIL:/m.test(output)) return 'killed';
    if (cmd === process.execPath && result.stdout.split('\n').some(row => row.startsWith('{') && JSON.parse(row).tests?.failed > 0)) return 'killed';
    if (/error\[E\d+\]|\[build failed\]/.test(output)) return 'unviable';
    throw new Error(`${cmd} ${args.join(' ')} failed: ${output.slice(-4000)}`);
  }
  function plan(file: string): Suite {
    switch (language(file)) {
      case 'desktop': {
        catalog ??= discover(root);
        const selected = select(catalog, {affected: [file], tiers: ['unit'], platform: process.platform});
        const checks = selected.map(check => check.file);
        const cost = optimize(selected, previous);
        return {checks, costMs: cost.unknownChecks ? 0 : cost.estimatedWorkMs,
          run: baseline => checks.length ? invoke(baseline, process.execPath, ['--experimental-strip-types', runner, 'unit', 'quiet', ...checks], join(work, 'desktop')) : 'survived'};
      }
      case 'go': return {checks: ['netd'], costMs: 0, run: baseline => invoke(baseline, 'python3', [daemon, 'mutation'])};
      case 'rust': {
        cargo ??= cargoWorkspace(root, paths);
        const job = selectRust(cargo, [file], false, []);
        if (!job) throw new Error(`Planner did not select a package for ${file}`);
        const checks = job.packages === 'all' ? [...cargo.packages.keys()] : job.packages;
        const profile = /^\[profile.ci\]/m.test(readFileSync(join(root, 'Cargo.toml'), 'utf8')) ? ['--profile', 'ci'] : [];
        const exe = process.platform === 'win32' ? '.exe' : '';
        return {checks, costMs: 0, run(baseline) {
          if (job.netd && !prepared.has('netd')) {
            env.OMGUI_NETD = join(work, `omgui-netd${exe}`);
            execFileSync('go', ['build', '-C', 'netd', '-buildvcs=false', '-tags', 'omgui_netd_test', '-o', env.OMGUI_NETD, './cmd/omgui-netd'], options);
            prepared.add('netd');
          }
          if (job.stub && !prepared.has('stub')) {
            execFileSync('cargo', ['build', '--locked', ...profile, '-p', 'omgui-sandbox-stub'], options);
            env.OMGUI_SANDBOX_STUB = join(env.CARGO_TARGET_DIR!, profile.length ? 'ci' : 'debug', `omgui-sandbox-stub${exe}`);
            prepared.add('stub');
          }
          return invoke(baseline, 'cargo', ['test', '--locked', ...profile, ...checks.flatMap(name => ['-p', name])]);
        }};
      }
      default: throw new Error(`No mutation suite for ${file}`);
    }
  }
  const results = [];
  const reports = new Map<string, {file: string; checks: string[]; total: number; sampled: number; viable: number; costMs: number}>();
  const measured = new Map<string, number>();
  const estimates = new Map<string, number>();
  let spent = 0;
  let viable = 0;
  for (const file of files.keys()) reports.set(file, {file, checks: [], total: 0, sampled: 0, viable: 0, costMs: 0});
  for (const mutant of mutants) reports.get(mutant.file)!.total++;
  const order = mutants.map(mutant => ({mutant, rank: hash(mutant.key)})).sort((a, b) => a.rank < b.rank ? -1 : a.rank > b.rank ? 1 : 0);
  for (const {mutant} of order) {
    if (results.length >= budget.prCount || spent >= budget.prMs) break;
    const {file, start, end, replacement, key, line} = mutant;
    const report = reports.get(file)!;
    if (report.sampled >= budget.fileCount || report.viable && (report.viable + 1) * report.costMs > budget.fileMs) continue;
    let suite = suites.get(file);
    if (!suite) {
      suite = plan(file);
      suites.set(file, suite);
      report.checks = suite.checks;
      report.costMs = suite.costMs;
    }
    const kind = language(file)!;
    const id = JSON.stringify([kind, ...suite.checks]);
    const estimate = suite.costMs || measured.get(id) || estimates.get(kind) || 0;
    if (viable && spent + estimate > budget.prMs) continue;
    if (!measured.has(id)) {
      if (!results.length) sandbox(root, work, paths);
      const before = Date.now();
      suite.run(true);
      const elapsed = Date.now() - before;
      measured.set(id, elapsed);
      estimates.set(kind, elapsed);
    }
    report.costMs = Math.max(1, suite.costMs || measured.get(id)!);
    if (viable && spent + report.costMs > budget.prMs) continue;
    const source = files.get(file)!;
    const path = join(work, file);
    writeFileSync(path, Buffer.concat([source.subarray(0, start), Buffer.from(replacement), source.subarray(end)]));
    const before = Date.now();
    const status = suite.run(false);
    const durationMs = Date.now() - before;
    results.push({key, file, line, status, durationMs});
    writeFileSync(path, source);
    report.sampled++;
    if (status !== 'unviable') {
      report.viable++;
      viable++;
    }
    spent += status === 'unviable' ? durationMs : report.costMs;
  }
  return {budget, viable, files: [...reports.values()], results};
}
