import {execFileSync} from 'node:child_process';
import {resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {parseArgs} from 'node:util';
import {commands, control} from '../driver/control.mjs';
import type {Tier} from '../verification/catalog.ts';
import {discover, select} from '../verification/catalog.ts';
import {coverage, results, run} from '../verification/run.ts';

const root = fileURLToPath(new URL('../../', import.meta.url));
const tiers: Tier[] = ['static', 'unit', 'native', 'runtime', 'lifecycle'];
const help = {
  features: 'features — list feature directories and registered checks',
  dependencies: 'dependencies <feature> — production imports and their reverse edges',
  coverage: `coverage [feature|feature.behavior] [--tier <name> | --max-tier <name>] [--check]
    Counts registered checks for this platform and selection, not lines of code.
    A test file counts once, not once per assertion. Runtime and lifecycle checks count by behavior.
    executed counts current runs, including failures. Stale, skipped and unrun checks do not count.
    --check requires a nonempty selection with a fresh pass for every check.
    Example: omgui-dev verify composer.submit && omgui-dev coverage composer.submit --check`,
  verify: `verify <feature|feature.behavior> | --all | --affected [--base <ref>] | --failed | --files <paths...>
    --plan                    show selected checks without running them
    --tier <name>             only this tier (repeatable)
    --max-tier <name>         stop after this tier: ${tiers.join(' < ')}
    --artifacts <directory>   retain runtime screenshots
    --dark                    request a dark Electron theme
    --verbose                 stream diagnostics to stderr
    Runtime checks need the built app, addon and a display. Use doctor for prerequisites.`,
  ...commands,
  inspect: `inspect <feature> — show checks and dependencies; ${commands.inspect} — live state`,
};

function changed(base: string) {
  const git = (...args: string[]) => execFileSync('git', args, {cwd: root, encoding: 'utf8'});
  const commit = git('rev-parse', '--verify', '--end-of-options', `${base}^{commit}`).trim();
  const ancestor = git('merge-base', commit, 'HEAD').trim();
  const tracked = git('diff', '--no-renames', '--name-only', '-z', ancestor, '--');
  const added = git('ls-files', '--others', '--exclude-standard', '-z', '--', 'desktop', 'tooling', 'crates', '.github');
  return [...new Set((tracked + added).split('\0').filter(Boolean))];
}

function parseTier(tier: string) {
  const match = tiers.find(name => name === tier);
  if (!match) throw new Error(`Unknown tier ${tier}. Choose ${tiers.join(', ')}.`);
  return match;
}

async function main() {
  const {values, positionals} = parseArgs({allowPositionals: true, options: {
    help: {type: 'boolean', short: 'h'}, json: {type: 'boolean'}, instance: {type: 'string'},
    'dry-run': {type: 'boolean'}, all: {type: 'boolean'}, failed: {type: 'boolean'}, affected: {type: 'boolean'},
    base: {type: 'string'}, tier: {type: 'string', multiple: true}, 'max-tier': {type: 'string'},
    plan: {type: 'boolean'}, check: {type: 'boolean'}, files: {type: 'boolean'}, dark: {type: 'boolean'},
    verbose: {type: 'boolean'}, artifacts: {type: 'string'},
  }});
  const [cmd, target, ...extra] = positionals;
  if (cmd && !Object.hasOwn(help, cmd)) throw new Error(`Unknown command ${cmd}. Run omgui-dev --help.`);
  if (!cmd || values.help) {
    if (values.json) return cmd ? {command: cmd, usage: help[cmd as keyof typeof help]} : help;
    if (cmd) return console.log(help[cmd as keyof typeof help]);
    return console.log('omgui-dev — isolated desktop development and verification\n' +
      'Use --instance <name> for a separate workspace. Commands return JSON.\n\n' + Object.values(help).join('\n'));
  }
  const inspectFeature = cmd === 'inspect' && !['focus', 'windows', 'text', 'input'].includes(target);
  const live = !['features', 'dependencies', 'coverage', 'verify'].includes(cmd) && !inspectFeature;
  for (const option of Object.keys(values)) {
    if (option === 'json') continue;
    if (option === 'instance' && live) continue;
    if (option === 'dry-run' && cmd === 'cleanup') continue;
    if (option === 'check' && cmd === 'coverage') continue;
    if ((option === 'tier' || option === 'max-tier') && cmd === 'coverage') continue;
    if (cmd === 'verify' && option !== 'check' && option !== 'instance') continue;
    throw new Error(`--${option} is not valid for ${cmd}. Run omgui-dev ${cmd} --help.`);
  }
  if (live) {
    const output = await control(root, positionals, {instance: values.instance, dryRun: values['dry-run']});
    if (cmd === 'doctor' && !output.ready) process.exitCode = 1;
    return output;
  }
  if ((extra.length && !(cmd === 'verify' && values.files)) || (cmd === 'features' && target)) {
    throw new Error(`Usage: ${help[cmd as keyof typeof help]}`);
  }
  const catalog = discover(root);
  const {features, checks} = catalog;
  if (cmd === 'features') return features.map(feature => ({feature, checks: checks.filter(c => c.feature === feature).length}));
  if (cmd === 'dependencies' || cmd === 'inspect') {
    if (!features.includes(target)) throw new Error(`Unknown feature ${target ?? ''}. Run omgui-dev features.`);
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
  if ([target, values.all, values.affected, values.failed].filter(Boolean).length !== 1 ||
      (values.base !== undefined && !values.affected) || (values.files && !target)) {
    throw new Error(`Usage: ${help.verify}`);
  }
  const affected = values.affected ? changed(values.base ?? 'origin/main') : undefined;
  const failed = values.failed ? Object.values(results(root)).filter(r => r.status === 'failed').map(r => r.id) : undefined;
  const files = values.files ? new Set([target, ...extra].map(path => path.startsWith('desktop/') ? path : `desktop/${path}`)) : undefined;
  const candidates = select(catalog, {target: files ? undefined : target, all: values.all || values.files, affected, failed,
    tiers: filter, platform: process.platform});
  const selected = files ? candidates.filter(check => files.has(check.file)) : candidates;
  if (files) {
    for (const check of selected) files.delete(check.file);
    if (files.size) throw new Error(`No matching checks: ${[...files].join(', ')}`);
  }
  if (values.plan || values['dry-run']) return {affected, checks: selected};
  if (values.dark) process.env.OMGUI_DEV_DARK = '1';
  const executed = await run(root, selected, {verbose: values.verbose, artifacts: values.artifacts && resolve(values.artifacts)});
  if (executed.some(r => r.status === 'failed') || (selected.length && !executed.some(r => r.status === 'passed'))) process.exitCode = 1;
  return {results: executed};
}

main().then(value => {
  if (value !== undefined) console.log(JSON.stringify(value, null, 2));
}).catch(error => {
  console.error(JSON.stringify({error: error.message}));
  process.exitCode = 1;
});
