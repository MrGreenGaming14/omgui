import {execFileSync} from 'node:child_process';
import {resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {parseArgs} from 'node:util';
import {diagnose, usage as doctorUsage} from '../doctor/cli.ts';
import {commands, control} from '../driver/control.mjs';
import {doctor} from '../doctor/index.ts';
import {formal} from '../formal/index.ts';
import {mutate} from '../mutation/index.ts';
import {queueSettings} from '../queue/index.ts';
import {task, taskHelp} from '../tasks/index.ts';
import {discover, select} from '../verification/catalog.ts';
import {certify} from '../verification/certificate.ts';
import {drift} from '../verification/drift.ts';
import {graphHealth} from '../verification/graph-health.ts';
import {history} from '../verification/history.ts';
import {applyObservations, auditObservations, tracingAvailable} from '../verification/observe.ts';
import {optimize, tiers} from '../verification/optimize.ts';
import {plan, staticJobs} from '../verification/plan.ts';
import {timings} from '../verification/result-state.ts';
import {coverage, results, run} from '../verification/run.ts';

const launcher = 'node tooling/omgui-dev.mjs';
const help = {
  doctor: doctorUsage,
  formal: 'formal — check TLA+ state machines and Lean proofs under formal/',
  mutate: `mutate [--base <ref>] [--json] — sample changed Rust, Go and desktop JS/TS lines against origin/main.
    Runs affected desktop units, planned Cargo packages and daemon suites. Viable survivors fail.
    For genuine equivalents, add {key, reason} to .github/ci/mutation-equivalents.json.`,
  queue: 'queue settings --print — print the GitHub auto-merge and stacked branch check setup commands without applying them',
  history: `history [--branch <name>] [--check <id>] [--limit <N>] [--suggest-budgets] [--json]
    Compare all attempts of the last N completed runs (default 10, max 100). Requires gh.
    Defaults to release pushes on main. Other branches select CI runs by head branch across all events.
    Margin is budget minus maximum. Suggested budgets are p99 × 1.2; nothing is changed.
    Report metric(name, value, {unit, budget?}) via the scenario run context or import metric from
    tooling/driver/metric.mjs in Node tests. Budgets: {lte: 100} or {lt: {default: 200, win32: 350}}.`,
  audit: `audit [--base <ref>] — check registration, observed file reads and coverage drift from origin/main
    Missing observations are reported separately. To trace a check on Linux, run verify <id> --observe.
    For dynamic reads, export const verificationInputs = ['repo/path', 'fixtures/'] from the check.
    Intentional removals: .github/ci/verification-removals.json is an array of {key, reason}.
    Use the exact key from requiredJustifications. Prior reasons may be removed; they never waive a new loss.`,
  optimize: `optimize --plan [feature|feature.behavior | --affected [--base <ref>]] [--tier <name> | --max-tier <name>]
    Estimates launches and the critical path from local timings. Unmeasured costs are modeled.
    verify uses the same batches. Timing data can reorder work but cannot remove checks.`,
  plan: 'plan [--base <ref>] — preview CI checks for HEAD against origin/main or the given base',
  certify: 'certify [--base <ref>] [--ci] — emit a Lean coverage certificate for HEAD; --ci publishes the scheduled jobs with receipt reuse',
  features: 'features — list feature directories and registered checks',
  dependencies: 'dependencies <feature> — production imports and their reverse edges',
  'graph-health': `graph-health [--json] — rank crates and features by reverse transitive dependents (excluding self).
    Desktop ranks each feature by its largest single-project rebuild cone, including test projects.
    Unchanged declarations stop propagation. For changed declarations, direct counts immediate consumers
    and revTrans bounds the cascade if all re-emit changes. Cycles use production feature imports only.
    Rust counts normal workspace dependencies and reports implementation and API crates separately.
    Estimated private-edit rebuilds include the edited crate.`,
  coverage: `coverage [feature|feature.behavior] [--tier <name> | --max-tier <name>] [--check]
    coverage --diff <ref> [--check] — compare obligation and dependency changes across platforms;
    --check fails for unjustified losses. This compares registrations, not historical execution.
    Counts registered checks for this platform and selection, not lines of code.
    A test file counts once, not once per assertion. Runtime and lifecycle checks count by behavior.
    executed counts current runs, including failures. Stale, skipped and unrun checks do not count.
    --check requires a nonempty selection with a fresh pass for every check.
    Example: ${launcher} verify composer.submit && ${launcher} coverage composer.submit --check`,
  verify: `verify <feature|feature.behavior> | --all | --affected [--base <ref>] | --failed | --files <paths...>
    --plan                    show selected checks without running them
    --tier <name>             only this tier (repeatable)
    --max-tier <name>         stop after this tier: ${tiers.join(' < ')}
    --observe                 trace tracked inputs per selected check (Linux with strace)
    --artifacts <directory>   retain runtime screenshots
    --dark                    request a dark Electron theme
    --verbose                 stream diagnostics to stderr
    Runtime checks need the built app, addon and a display. Use doctor for prerequisites.`,
  ...commands,
  task: taskHelp,
  inspect: `inspect <feature> — show checks and dependencies; ${commands.inspect} — live state`,
};

function changed(root: string, base: string) {
  const git = (...args: string[]) => execFileSync('git', args, {cwd: root, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024});
  const commit = git('rev-parse', '--verify', '--end-of-options', `${base}^{commit}`).trim();
  const ancestor = git('merge-base', commit, 'HEAD').trim();
  const tracked = git('diff', '--no-renames', '--name-only', '-z', ancestor, '--');
  const added = git('ls-files', '--others', '--exclude-standard', '-z');
  return [...new Set((tracked + added).split('\0').filter(Boolean))];
}

function parseTier(tier: string) {
  const match = tiers.find(name => name === tier);
  if (!match) throw new Error(`Unknown tier ${tier}. Choose ${tiers.join(', ')}.`);
  return match;
}

export async function main(root: string, args: string[]) {
  const command = args.findIndex(arg => arg !== '--json');
  if (args[command] === 'history' && !args.includes('--help') && !args.includes('-h')) {
    return history(root, args.slice(command + 1));
  }
  const {values, positionals} = parseArgs({args, allowPositionals: true, options: {
    help: {type: 'boolean', short: 'h'}, json: {type: 'boolean'}, instance: {type: 'string'},
    'dry-run': {type: 'boolean'}, all: {type: 'boolean'}, failed: {type: 'boolean'}, affected: {type: 'boolean'},
    base: {type: 'string'}, tier: {type: 'string', multiple: true}, 'max-tier': {type: 'string'},
    issue: {type: 'string'}, draft: {type: 'boolean'}, rebase: {type: 'boolean'},
    plan: {type: 'boolean'}, check: {type: 'boolean'}, files: {type: 'boolean'}, dark: {type: 'boolean'},
    verbose: {type: 'boolean'}, artifacts: {type: 'string'}, observe: {type: 'boolean'},
    diff: {type: 'string'}, ci: {type: 'boolean'},
    fix: {type: 'boolean'}, print: {type: 'boolean'},
  }});
  const [cmd, target, ...extra] = positionals;
  if (cmd && !Object.hasOwn(help, cmd)) throw new Error(`Unknown command ${cmd}. Run ${launcher} --help.`);
  if (!cmd || values.help) {
    if (values.json) return cmd ? {command: cmd, usage: help[cmd as keyof typeof help]} : help;
    if (cmd) return console.log(help[cmd as keyof typeof help]);
    return console.log(`${launcher} — isolated desktop development and verification\n` +
      'Use --instance <name> for a separate workspace. Commands return JSON.\n\n' + Object.values(help).join('\n'));
  }
  if (cmd === 'history') throw new Error(`Usage: ${help.history}`);
  if (cmd === 'task') return task(root, positionals.slice(1), values, doctor);
  if (cmd === 'mutate') {
    if (target || Object.keys(values).some(option => option !== 'base' && option !== 'json')) throw new Error(`Usage: ${help.mutate}`);
    try {
      const report = await mutate(root, values.base ?? 'origin/main');
      if (!report.ok) process.exitCode = 1;
      return report;
    } catch (error) {
      if (!values.json || !(error instanceof Error)) throw error;
      process.exitCode = 1;
      return {ok: false, evidence: 'none', status: 'infrastructure-failure', error: error.message};
    }
  }
  if (cmd === 'queue') {
    if (target !== 'settings' || extra.length || !values.print || Object.keys(values).some(key => key !== 'print' && key !== 'json')) {
      throw new Error(`Usage: ${help.queue}`);
    }
    const script = queueSettings();
    if (values.json) return {script};
    process.stdout.write(script);
    return;
  }
  const inspectFeature = cmd === 'inspect' && !['focus', 'windows', 'text', 'input'].includes(target);
  const live = Object.hasOwn(commands, cmd) && !inspectFeature;
  for (const option of Object.keys(values)) {
    if (option === 'json') continue;
    if (cmd === 'doctor' && option === 'fix') continue;
    if (option === 'fix') throw new Error('--fix is only valid for doctor.');
    if (option === 'instance' && live) continue;
    if (option === 'dry-run' && cmd === 'cleanup') continue;
    if ((cmd === 'audit' || cmd === 'plan') && option === 'base') continue;
    if (cmd === 'certify' && (option === 'base' || option === 'ci')) continue;
    if (cmd === 'coverage' && (option === 'check' || option === 'diff')) continue;
    if (cmd === 'coverage' && (option === 'tier' || option === 'max-tier')) continue;
    if (cmd === 'optimize' && ['base', 'affected', 'plan', 'tier', 'max-tier'].includes(option)) continue;
    if (['issue', 'draft', 'rebase'].includes(option)) throw new Error(`--${option} is only valid for task.`);
    if (cmd === 'verify' && !['check', 'instance', 'diff', 'ci', 'print'].includes(option)) continue;
    throw new Error(`--${option} is not valid for ${cmd}. Run ${launcher} ${cmd} --help.`);
  }
  if (cmd === 'doctor') {
    if (target) throw new Error(`Usage: ${doctorUsage}`);
    return diagnose(root, values.fix);
  }
  if (live) return control(root, positionals, {instance: values.instance, dryRun: values['dry-run']});
  if ((extra.length && !values.files) || (['features', 'graph-health', 'audit', 'plan', 'certify', 'formal'].includes(cmd) && target)) {
    throw new Error(`Usage: ${help[cmd as keyof typeof help]}`);
  }
  const base = values.base ?? 'origin/main';
  if (cmd === 'graph-health') return graphHealth(root);
  if (cmd === 'formal') {
    const report = formal(root);
    if (!report.ok) process.exitCode = 1;
    return report;
  }
  if (cmd === 'plan') return plan(root, base, 'HEAD', {name: 'pull_request', ref: ''});
  if (cmd === 'certify') {
    process.stdout.write(`${JSON.stringify(certify(root, base, values.ci))}\n`);
    return;
  }
  const catalog = discover(root);
  const {features, checks} = catalog;
  if (cmd === 'audit') {
    const comparison = drift(root, catalog, base);
    const observations = auditObservations(root, catalog);
    const violations = [...comparison.violations, ...observations.violations];
    if (violations.length) process.exitCode = 1;
    const paths = new Set(changed(root, comparison.mergeBase));
    const changedChecks = checks.filter(c => c.tier !== 'static' && paths.has(c.file)).map(c => c.file);
    return {features: features.length, registered: checks.length, comparison, observations, changedChecks, violations};
  }
  if (values.diff !== undefined) {
    if (target || values.tier || values['max-tier']) throw new Error(`Usage: ${help.coverage}`);
    const comparison = drift(root, catalog, values.diff);
    if (values.check && comparison.violations.length) process.exitCode = 1;
    return comparison;
  }
  if (cmd === 'features') return features.map(feature => ({feature, checks: checks.filter(c => c.feature === feature).length}));
  if (cmd === 'dependencies' || cmd === 'inspect') {
    if (!features.includes(target)) throw new Error(`Unknown feature ${target ?? ''}. Run ${launcher} features.`);
    const {dependencies} = catalog;
    return {feature: target, dependencies: dependencies[target] ?? [],
      dependents: features.filter(feature => dependencies[feature]?.includes(target)),
      checks: cmd === 'inspect' ? checks.filter(c => c.feature === target) : undefined};
  }
  if (values.tier && values['max-tier']) throw new Error('Use either --tier or --max-tier.');
  const filter = values['max-tier'] ? tiers.slice(0, tiers.indexOf(parseTier(values['max-tier'])) + 1) : values.tier?.map(parseTier);
  if (cmd === 'coverage') {
    const selected = select(catalog, {target, all: !target, tiers: filter, platform: process.platform});
    const history = results(root);
    const report = coverage(selected, history);
    if (values.check && (!selected.length || report.passed !== selected.length)) process.exitCode = 1;
    return report;
  }
  const all = values.all || (cmd === 'optimize' && !target && !values.affected);
  if ([target, all, values.affected, values.failed].filter(Boolean).length !== 1 ||
      (values.base !== undefined && !values.affected) || (values.files && !target) || (cmd === 'optimize' && !values.plan)) {
    throw new Error(`Usage: ${cmd === 'optimize' ? help.optimize : help.verify}`);
  }
  const affected = values.affected ? changed(root, base) : undefined;
  const failed = values.failed ? Object.values(results(root)).filter(r => r.status === 'failed').map(r => r.id) : undefined;
  const files = values.files ? new Set([target, ...extra].map(path => path.replaceAll('\\', '/').replace(/^(\.\/)+/, ''))
    .map(path => path.startsWith('desktop/') ? path : `desktop/${path}`)) : undefined;
  const options = {target: files ? undefined : target, all: all || values.files, affected, failed,
    tiers: filter, platform: process.platform};
  const candidates = select(catalog, options);
  if (affected?.length) {
    const learned = new Set(applyObservations(root, catalog, affected));
    if (learned.size) {
      for (const check of candidates) learned.add(check);
      candidates.length = 0;
      for (const check of select(catalog, {...options, affected: undefined})) if (learned.has(check)) candidates.push(check);
    }
  }
  const selected = files ? candidates.filter(check => files.has(check.file)) : candidates;
  if (files) {
    for (const check of selected) files.delete(check.file);
    if (files.size) throw new Error(`No matching checks: ${[...files].join(', ')}`);
  }
  const changedChecks = new Set<string>(JSON.parse(process.env.OMGUI_OBSERVE_FILES ?? '[]'));
  const observe = new Set(selected.filter(c => c.tier !== 'static' && (values.observe || changedChecks.has(c.file))).map(c => c.id));
  if (values.plan || values['dry-run']) {
    const {batches, ...plan} = optimize(selected, timings(root), observe);
    const ciStaticJobs = affected && Object.entries(staticJobs(affected)).filter(([, selected]) => selected).map(([name]) => name);
    return {affected, ciStaticJobs, checks: selected, ...plan, batches: batches.map(batch => batch.map(check => check.id))};
  }
  if (observe.size && !tracingAvailable()) throw new Error('File observation requires Linux and a working strace installation.');
  if (values.dark) process.env.OMGUI_DEV_DARK = '1';
  const executed = await run(root, selected, {observe, verbose: values.verbose, artifacts: values.artifacts && resolve(values.artifacts)});
  const observations = observe.size ? auditObservations(root, {...catalog, checks: selected.filter(c => observe.has(c.id))}) : undefined;
  if (observations?.violations.length || executed.some(r => r.status === 'failed') ||
      (selected.length && !executed.some(r => r.status === 'passed'))) process.exitCode = 1;
  return {results: executed, observations};
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main(fileURLToPath(new URL('../../', import.meta.url)), process.argv.slice(2)).then(value => {
    if (value !== undefined) console.log(JSON.stringify(value, null, 2));
  }).catch(error => {
    console.error(JSON.stringify({error: error.message}));
    process.exitCode = 1;
  });
}
