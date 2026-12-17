import {execFileSync} from 'node:child_process';
import {appendFileSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import {language, policy} from '../mutation/discover.ts';
import type {Check} from './catalog.ts';
import {git} from './discovery-git.ts';
import {inventory} from './inventory.ts';
import type {Inventory} from './inventory.ts';
import {analyze, summary} from './plan.ts';
import type {Analysis, Plan} from './plan.ts';
import {platforms, python, runners} from './platforms.ts';
import {reachability} from './reachability.ts';

const proof = '.github/ci/Coverage.lean';

type Desktop = Plan['desktop'][number];
interface MacosJob {
  os: string;
  go: boolean; go_key: string;
  rust: boolean; rust_key: string; rust_plan: Plan['rust'][string] | null; rust_done: string[];
  desktop: (Desktop & {key: string}) | null;
}
interface Schedule {
  outputs: {
    lint: boolean; lint_key: string;
    theme: boolean; theme_key: string;
    formal: boolean; formal_key: string;
    mutation_key: string;
    go_os: string[]; go_key: Record<string, string>;
    rust_os: string[]; rust_key: Record<string, string>; rust_plan: Plan['rust']; rust_done: string[];
    desktop: (Desktop & {key: string})[];
    macos: MacosJob | null;
  };
  reused: Record<string, string>;
}

interface Obligation {
  id: string; node: string; selected: boolean; key: string; ran: boolean; receipt: string;
  job: string; platform: string; matrix: string; expected: string[];
}

function desktopIncludes(row: Desktop, check: Check) {
  switch (check.tier) {
    case 'unit': return row.units && (!row.unit_files.length || row.unit_files.includes(check.file));
    case 'native': return row.addon && (row.native === 'full' || row.native.split(' ').includes(check.file.slice('desktop/'.length)));
    case 'runtime': case 'lifecycle': return row.smoke && row.bundle && row.addon && row.runtime_files.includes(check.file);
    case 'static': return false;
  }
}

export function schedule(plan: Plan, ci = false): Schedule {
  const script = fileURLToPath(new URL('../../.github/ci/ci_reuse.py', import.meta.url));
  return JSON.parse(execFileSync(python, [script, ci ? 'schedule' : 'preview'], {input: JSON.stringify(plan), encoding: 'utf8'}));
}

export function certificate(raw: Inventory, {plan, paths, catalog, root, base, commit, event}: Analysis, {outputs, reused}: Schedule) {
  const mutationPaths: string[] = [];
  const ref = event.mutationBase ?? base;
  if (ref && (event.name === 'pull_request' || event.name === 'merge_group')) {
    const from = git(root, 'rev-parse', '--verify', '--end-of-options', `${ref}^{commit}`).trim();
    const diff = git(root, 'diff', '--no-renames', '--no-ext-diff', '--no-textconv', '--name-only', '-z', `${from}...${commit}`, '--');
    for (const path of diff.split('\0')) if (language(path) || path === policy) mutationPaths.push(path);
  }
  const marked = new Set(paths);
  const mutationInputs = mutationPaths.map(path => marked.has(path) ? path : `mutation-input:${path}`);
  for (const input of mutationInputs) marked.add(input);
  const changed = [...marked];
  const graph = reachability(raw, paths, catalog, mutationInputs);
  const obligations: Obligation[] = [];
  const claims = new Map<string, string>();
  const jobs = new Map<string, string>();
  function obligation(id: string, node: string, platform: string, job: string, selected: boolean, matrix: string, expected = [id], stage = '') {
    const key = plan.jobs[job]?.key ?? '';
    const receipt = reused[job + stage] ?? '';
    const instance = `${platform} ${id}`;
    if (selected && (!key || matrix !== key && receipt !== key)) throw new Error(`Not wired: ${instance}`);
    obligations.push({id: instance, node, selected, key, matrix, job: job + stage, platform, expected, ran: false, receipt});
    if (!jobs.has(id)) jobs.set(id, instance);
    return instance;
  }
  if (mutationPaths.length || plan.mutation.length) {
    const planned = new Set(plan.mutation);
    const selected = planned.size > 0 && mutationPaths.every(path => planned.has(path));
    obligation('mutation', 'job:mutation', 'linux', 'mutation', selected, selected ? outputs.mutation_key : '', ['mutation-report']);
  }
  const lint = [...raw.items].filter(path => /^tooling\/.+\.test\.ts$|^\.github\/ci\/test[_A-Za-z0-9]*\.py$/.test(path) || path === '.github/ci/test-release-attempt.sh');
  obligation('lint', 'job:lint', 'linux', 'lint', plan.lint, outputs.lint ? outputs.lint_key : '', ['lint', ...lint]);
  obligation('theme', 'job:theme', 'linux', 'theme', plan.theme, outputs.theme ? outputs.theme_key : '');
  obligation('formal', 'job:formal', 'linux', 'formal', plan.formal, outputs.formal ? outputs.formal_key : '');
  for (const path of lint) claims.set(path, 'linux lint');
  for (const {platform, os, node: platformId, go} of platforms) {
    const macos = platform === 'macos' ? outputs.macos : null;
    for (const {path, platform: target, suite} of raw.go) {
      if (target !== go) continue;
      const expected = [suite, ...(raw.cases.get(path) ?? []).map(name => `${suite}:${name}`)];
      const goMatrix = platform === 'macos'
        ? (macos?.os === os && macos.go ? macos.go_key : '')
        : (outputs.go_os.includes(os) ? outputs.go_key[os] : '');
      const id = obligation(`${suite}:${path}`, 'job:go', platform, `go:${os}`, plan.go.includes(os), goMatrix, expected);
      claims.set(path, id);
    }
    for (const name of raw.rust.directories.values()) {
      const node = `cargo:${name}`;
      const includes = (packages?: string[] | 'all') => packages === 'all' || !!packages?.includes(name);
      for (const stage of ['units', 'integrations']) {
        const targets = raw.rust.targets.filter(t => t.pkg === name && t.stage === stage && t.platforms.includes(platform));
        if (!targets.length) continue;
        const id = `${node}:${stage}`;
        const expected = targets.filter(t => t.binary).map(t => `${id}:${t.name}`);
        if (platform === 'linux') for (const t of targets) if (t.doctest) expected.push(`doctest:${t.name}`);
        const runs = platform === 'macos'
          ? macos?.os === os && macos.rust && !macos.rust_done.includes(stage) && includes(macos.rust_plan?.packages)
          : outputs.rust_os.includes(os) && !outputs.rust_done.includes(`${stage}:${os}`) && includes(outputs.rust_plan[os]?.packages);
        const rustMatrix = runs ? (platform === 'macos' ? macos!.rust_key : outputs.rust_key[os]) : '';
        obligation(id, node, platform, `rust:${os}`, includes(plan.rust[os]?.packages), rustMatrix, expected, `:${stage}`);
      }
    }
    const row = plan.desktop.find(r => r.platform === platform && r.os === os);
    const matrix = platform === 'macos'
      ? (macos?.os === os ? macos.desktop : null)
      : outputs.desktop.find(r => r.platform === platform && r.os === os);
    function desktop(id: string, node: string, includes: (row: Desktop) => boolean) {
      return obligation(id, node, platform, `desktop:${platform}`, !!row && includes(row), matrix && includes(matrix) ? matrix.key : '');
    }
    for (const field of ['typecheck', 'bundle'] as const) {
      desktop(field, platform === 'linux' ? `job:${field}` : 'job:desktop', r => r[field]);
    }
    for (const check of catalog.checks) {
      if (check.tier !== 'static' && (!check.platforms || check.platforms.includes(platformId))) {
        claims.set(check.file, desktop(check.file, check.file, r => desktopIncludes(r, check)));
      }
    }
  }
  for (const path of raw.items) {
    if (claims.has(path)) continue;
    if (/^desktop\/features\/[^/]+\/verify\/[^/]+\.mjs$/.test(path) && !/[._-](?:test|spec|lifecycle|runtime)\./.test(path)) {
      const seen = new Set([path]);
      for (const file of seen) {
        if (/\.(runtime|lifecycle)\.mjs$/.test(file) && claims.has(file)) {
          claims.set(path, claims.get(file)!);
          break;
        }
        for (const consumer of catalog.graph.reverse.get(file) ?? []) seen.add(consumer);
      }
    } else if (path.endsWith('.rs') || !/[._-](?:test|spec)\.[^/]+$|(^|\/)test[_-]/.test(path)) {
      for (let input = path; input; input = input.slice(0, input.lastIndexOf('/', input.length - 2) + 1)) {
        const target = raw.rust.claims.get(input);
        if (target && jobs.has(target)) {
          claims.set(path, jobs.get(target)!);
          break;
        }
        if (path.endsWith('.rs')) break;
      }
    }
  }
  const excuses = [
    ...raw.rust.manual,
    ...raw.manual,
    ...raw.rust.unsupported.map(path => ({path, reason: 'Unsupported: cfg excludes every CI runner'})),
  ];
  const items = [...raw.items].map(path => ({path, claim: raw.invalid.has(path) ? '' : claims.get(path) ?? ''}));
  for (const {path} of excuses) items.push({path, claim: ''});
  graph.set('job:global', new Set(obligations.filter(o => o.node !== 'job:mutation').map(o => o.node)));
  for (const input of marked) for (const node of graph.get(input) ?? []) marked.add(node);
  const edges: [string, string][] = [];
  for (const [input, consumers] of graph) for (const file of consumers) edges.push([input, file]);
  return {full: plan.full, changed, edges, marked: [...marked], inventory: items, excuses, obligations};
}

export function certify(root: string, base: string, ci = false) {
  const event = ci ? {name: process.env.GITHUB_EVENT_NAME!, ref: process.env.GITHUB_REF!, mutationBase: process.env.MUTATION_BASE}
    : {name: 'pull_request', ref: ''};
  if (ci && (event.name === 'pull_request' || event.name === 'merge_group') && !event.mutationBase) throw new Error('Missing MUTATION_BASE');
  const raw = inventory(root);
  const analysis = analyze(root, base, 'HEAD', event);
  if (analysis.paths.includes(proof)) {
    throw new Error(`${proof} is repository-agnostic and fixed. Express the change as inventory, obligation or schedule data in tooling/verification instead.`);
  }
  const cert = certificate(raw, analysis, schedule(analysis.plan, ci));
  if (ci) {
    const helper = analysis.paths.some(path => path.startsWith('tooling/mutation/'));
    const backend = analysis.plan.mutation.some(path => language(path) === 'rust') ? analysis.plan.jobs[`rust:${runners.linux}`]?.key : '';
    appendFileSync(process.env.GITHUB_OUTPUT!, `mutation_helper=${helper}\nmutation_backend=${backend ?? ''}\n`);
    const languages = new Set(analysis.plan.mutation.map(language));
    if (analysis.plan.mutation.length && git(root, 'ls-tree', 'HEAD', '--', policy)) {
      for (const {key} of JSON.parse(git(root, 'show', `HEAD:${policy}`))) {
        languages.add(language(key.split(/:[0-9a-f]{64}:/, 1)[0]));
      }
    }
    for (const kind of ['go', 'rust'] as const) {
      appendFileSync(process.env.GITHUB_OUTPUT!, `mutation_${kind}=${languages.has(kind)}\n`);
    }
    const report = [summary(analysis.plan), `### Manual: ${raw.rust.manual.length + raw.manual.length}; unsupported: ${raw.rust.unsupported.length}`];
    for (const {path, reason} of cert.excuses) report.push(`- ${reason}: ${path}`.replace(/[\r\n]/g, ' '));
    appendFileSync(process.env.GITHUB_STEP_SUMMARY!, report.join('\n') + '\n');
  }
  return cert;
}
