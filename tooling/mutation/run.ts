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
import type {Budget, FileReport, Outcome, Progress} from './index.ts';

const runner = fileURLToPath(new URL('../verification/result-tests.ts', import.meta.url));
const daemon = fileURLToPath(new URL('../../.github/ci/ci_go.py', import.meta.url));
interface Suite {
  checks: string[];
  costMs: number;
  run(baseline: boolean): Outcome;
}

function sandbox(root: string, work: string, paths: string[]) {
  const dirs = new Set<string>();
  for (const path of paths) {
    const input = join(root, path);
    const stat = lstatSync(input, {throwIfNoEntry: false});
    if (!stat?.isFile()) continue;
    const output = join(work, path);
    const dir = dirname(output);
    if (!dirs.has(dir)) {
      mkdirSync(dir, {recursive: true});
      dirs.add(dir);
    }
    copyFileSync(input, output, constants.COPYFILE_FICLONE);
  }
  const modules = join(root, 'desktop/node_modules');
  if (existsSync(modules)) symlinkSync(realpathSync(modules), join(work, 'desktop/node_modules'), 'junction');
}

export function exercise(root: string, work: string, paths: string[], files: Map<string, Buffer>, mutants: Mutant[],
    state: Progress, budget: Budget, deadline: number) {
  const suites = new Map<string, Suite>();
  const previous = timings(root);
  const target = resolve(root, process.env.CARGO_TARGET_DIR ?? 'target/mutation');
  const env: NodeJS.ProcessEnv = {...process.env, NODE_TEST_CONTEXT: undefined, CARGO_TARGET_DIR: target};
  const options = {cwd: work, env, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024} as const;
  let cargo: Workspace | undefined;
  let catalog: Catalog | undefined;
  function invoke(baseline: boolean, cmd: string, args: string[], cwd = work): Outcome {
    const {error, status, stdout, stderr} = spawnSync(cmd, args, {...options, cwd});
    if (error) throw error;
    if (status !== 0 && baseline) throw new Error(`Unmodified tests failed: ${cmd} ${args.join(' ')}\n${(stdout + stderr).slice(-4000)}`);
    if (cmd === process.execPath) {
      const rows = stdout.trim().split('\n').map(row => JSON.parse(row));
      if (rows.length !== args.length - 4) throw new Error('Incomplete desktop test results');
      if (status === 1 && rows.some(row => row.tests?.failed > 0)) return 'killed';
      if (status === 0) return rows.some(row => row.tests?.passed > 0) ? 'survived' : 'skipped';
    } else if (cmd === 'python3' && status === 0) {
      const result = stdout.trim();
      if (result === 'killed' || result === 'survived' || result === 'unviable' || result === 'unexercised' || result === 'skipped') return result;
    } else if (cmd === 'cargo') {
      if (status && /^error\[E\d+\]/m.test(stderr)) return 'unviable';
      if (args[0] === 'nextest') {
        const tests = stdout.split('\n').filter(row => row.startsWith('{')).map(row => JSON.parse(row)).filter(row => row.type === 'test');
        if (status && tests.some(row => row.event === 'failed')) return 'killed';
        if (status === 0) return tests.some(row => row.event === 'ok') ? 'survived' : 'unexercised';
      } else {
        if (status && /^test result: FAILED\..* [1-9]\d* failed;/m.test(stdout)) return 'killed';
        if (status === 0) return /^test result: ok\. [1-9]\d* passed;/m.test(stdout) ? 'survived' : 'unexercised';
      }
    }
    throw new Error(`${cmd} ${args.join(' ')} failed: ${(stdout + stderr).slice(-4000)}`);
  }
  function plan(file: string): Suite {
    switch (language(file)) {
      case 'desktop': {
        catalog ??= discover(root);
        const selected = select(catalog, {affected: [file], tiers: ['unit'], platform: process.platform});
        const checks = selected.map(check => check.file);
        const cost = optimize(selected, previous);
        return {checks, costMs: cost.unknownChecks ? 0 : cost.estimatedWorkMs,
          run: baseline => invoke(baseline, process.execPath, ['--experimental-strip-types', runner, 'unit', 'quiet', ...checks], join(work, 'desktop'))};
      }
      case 'go': return {checks: ['netd'], costMs: 0, run: baseline => invoke(baseline, 'python3', [daemon, 'mutation', file])};
      case 'rust': {
        cargo ??= cargoWorkspace(root, paths);
        const job = selectRust(cargo, [file], false, []);
        if (!job) throw new Error(`Planner did not select a package for ${file}`);
        const checks = job.packages === 'all' ? [...cargo.packages.keys()] : job.packages;
        const profile = /^\[profile.ci\]/m.test(readFileSync(join(root, 'Cargo.toml'), 'utf8')) ? ['--profile', 'ci'] : [];
        const exe = process.platform === 'win32' ? '.exe' : '';
        const stub = 'omgui-sandbox-stub';
        const affectsStub = job.stub && cargo.closure([stub], false).has(cargo.owner(file)!);
        const archive = process.env.OMGUI_MUTATION_RUNTIME;
        const archived = archive && JSON.parse(readFileSync(join(archive, 'plan.json'), 'utf8'));
        const reuse = archived && JSON.stringify(archived.packages) === JSON.stringify(job.packages);
        const packages = checks.flatMap(name => ['-p', name]);
        return {checks, costMs: 0, run(baseline) {
          delete env.OMGUI_NETD;
          delete env.OMGUI_SANDBOX_STUB;
          if (job.netd) {
            env.OMGUI_NETD = archived?.netd ? join(archive!, 'omgui-netd') : join(work, `omgui-netd${exe}`);
            if (!existsSync(env.OMGUI_NETD)) execFileSync('go', ['build', '-C', 'netd', '-buildvcs=false', '-tags', 'omgui_netd_test', '-o', env.OMGUI_NETD, './cmd/omgui-netd'], options);
          }
          if (job.stub) {
            const rebuild = !baseline && affectsStub;
            env.OMGUI_SANDBOX_STUB = !rebuild && archived?.stub ? join(archive!, stub) : join(work, `${rebuild ? 'mutant' : 'original'}-stub${exe}`);
            if (rebuild || !existsSync(env.OMGUI_SANDBOX_STUB)) {
              const build = spawnSync('cargo', ['build', '--locked', ...profile, '-p', stub], options);
              if (build.error) throw build.error;
              if (build.status !== 0) {
                if (!baseline && /^error\[E\d+\]/m.test(build.stderr)) return 'unviable';
                throw new Error(`Stub build failed: ${build.stderr.slice(-4000)}`);
              }
              copyFileSync(join(target, profile.length ? 'ci' : 'debug', stub + exe), env.OMGUI_SANDBOX_STUB);
            }
          }
          if (reuse) {
            if (baseline) return 'survived';
            env.NEXTEST_EXPERIMENTAL_LIBTEST_JSON = '1';
            return invoke(false, 'cargo', ['nextest', 'run', '--locked', '--cargo-profile', 'ci', '--no-tests', 'warn', '--message-format', 'libtest-json-plus',
              ...packages, ...checks.includes('omgui-ci-features') ? [] : ['-p', 'omgui-ci-features']]);
          }
          return invoke(baseline, 'cargo', ['test', '--locked', ...profile, ...packages]);
        }};
      }
      default: throw new Error(`No mutation suite for ${file}`);
    }
  }
  const reports = new Map<string, FileReport>();
  const measured = new Map<string, {cost: number; outcome: Outcome}>();
  for (const file of files.keys()) reports.set(file, {file, checks: [], total: 0, sampled: 0, viable: 0, costMs: 0, elapsedMs: 0});
  for (const mutant of mutants) reports.get(mutant.file)!.total++;
  state.files = [...reports.values()];
  process.send!(state);
  if (!mutants.length) return;
  sandbox(root, work, paths);
  const order = mutants.map(mutant => ({mutant, rank: hash(mutant.key)})).sort((a, b) => a.rank < b.rank ? -1 : a.rank > b.rank ? 1 : 0);
  let reserved = 0;
  for (const {mutant} of order) {
    if (state.results.length >= budget.prCount) break;
    const {file, start, end, replacement, key, line} = mutant;
    const report = reports.get(file)!;
    const since = Date.now();
    const until = Math.min(deadline, since + budget.fileMs - report.elapsedMs);
    if (report.sampled >= budget.fileCount || reserved + report.costMs > budget.prMs || (report.sampled + 1) * report.costMs > budget.fileMs ||
        since + Math.max(report.costMs, 1) >= until) continue;
    const attempt = {file, key, line};
    state.active = {attempt, since, deadline: until};
    process.send!(state);
    let suite = suites.get(file);
    if (!suite) {
      suite = plan(file);
      suites.set(file, suite);
      report.checks = suite.checks;
    }
    const id = JSON.stringify([language(file), language(file) === 'go' ? file : '', ...suite.checks]);
    let baseline = measured.get(id);
    if (!baseline) {
      const before = Date.now();
      const outcome = suite.checks.length ? suite.run(true) : 'unexercised';
      if (outcome === 'killed' || outcome === 'unviable') throw new Error(`Unmodified tests failed for ${file}: ${outcome}`);
      baseline = {cost: Date.now() - before, outcome};
      measured.set(id, baseline);
    }
    report.costMs = Math.max(1, suite.costMs || baseline.cost);
    let status: Outcome = baseline.outcome;
    if (status === 'survived') {
      if (reserved + report.costMs > budget.prMs || Date.now() + report.costMs >= until) status = 'skipped';
      else {
        const source = files.get(file)!;
        const path = join(work, file);
        writeFileSync(path, Buffer.concat([source.subarray(0, start), Buffer.from(replacement), source.subarray(end)]));
        status = suite.run(false);
        writeFileSync(path, source);
      }
    }
    const durationMs = Date.now() - since;
    state.results.push({...attempt, status, durationMs});
    report.elapsedMs += durationMs;
    report.sampled++;
    if (status === 'survived' || status === 'killed') {
      report.viable++;
      reserved += Math.max(durationMs, report.costMs);
    } else reserved += durationMs;
    state.active = undefined;
    process.send!(state);
  }
}
