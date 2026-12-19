import {globSync, readFileSync} from 'node:fs';
import {posix, resolve} from 'node:path';
import {parse} from 'yaml';
import {discoverNpmLockfiles} from './dependencies.ts';
import type {Finding} from './policy.ts';

const sha = /^[\w.-]+\/[\w.-]+(?:\/[\w./-]+)?@[0-9a-f]{40}$/;
const publicationPermissions = {contents: 'write', 'id-token': 'write', attestations: 'write'};
const requiredEcosystems: Record<string, string> = {
  cargo: '/',
  gomod: '/netd',
  npm: '/desktop',
  'github-actions': '/',
};

type Document = Record<string, unknown>;

function asRecord(value: unknown) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  return value as Document;
}

function asArray(value: unknown) {
  if (!Array.isArray(value)) return [];
  return value;
}

function readOnly(permissions: unknown) {
  const map = asRecord(permissions);
  if (!map) return false;
  return Object.values(map).every(level => level === 'read' || level === 'none');
}

function sameObject(left: unknown, right: Record<string, string>) {
  const map = asRecord(left);
  if (!map) return false;
  const keys = Object.keys(map);
  return keys.length === Object.keys(right).length && keys.every(key => map[key] === right[key]);
}

function localTargetExists(uses: string, documents: Map<string, unknown>, reusable: boolean) {
  const path = uses.slice(2);
  if (reusable) return path.startsWith('.github/workflows/') && documents.has(path);
  return path.startsWith('.github/actions/') &&
    (documents.has(`${path}/action.yml`) || documents.has(`${path}/action.yaml`));
}

function checkUses(uses: string, documents: Map<string, unknown>, reusable: boolean) {
  if (uses.startsWith('./')) {
    if (!localTargetExists(uses, documents, reusable)) return `Unknown local action or workflow: ${uses}`;
    return undefined;
  }
  if (!sha.test(uses)) return `External Actions require a full commit SHA: ${uses}`;
  return undefined;
}

function scanAutoMerge(value: unknown, path: string, findings: Finding[]) {
  if (Array.isArray(value)) {
    value.forEach((item, index) => scanAutoMerge(item, `${path}[${index}]`, findings));
    return;
  }
  const record = asRecord(value);
  if (!record) return;
  for (const [key, child] of Object.entries(record)) {
    if (/auto[-_]?merge/i.test(key)) {
      findings.push({
        ecosystem: 'workflow',
        id: 'dependabot:auto-merge',
        title: 'Dependabot must not enable auto-merge',
        severity: 'high',
        reachability: 'unknown',
        location: `${path}.${key}`,
      });
    }
    scanAutoMerge(child, `${path}.${key}`, findings);
  }
}

function checkStep(step: unknown, path: string, documents: Map<string, unknown>, findings: Finding[]) {
  const record = asRecord(step);
  if (!record) return;
  if (typeof record.uses === 'string') {
    const reusable = false;
    const error = checkUses(record.uses, documents, reusable);
    if (error) {
      findings.push({
        ecosystem: 'workflow',
        id: 'workflow:unpinned-action',
        title: error,
        severity: 'high',
        reachability: 'unknown',
        location: path,
      });
    }
    const action = record.uses.toLowerCase().split('@', 1)[0];
    const withBlock = asRecord(record.with);
    if (action === 'actions/checkout' && withBlock?.['persist-credentials'] !== false) {
      findings.push({
        ecosystem: 'workflow',
        id: 'workflow:persist-credentials',
        title: 'actions/checkout must set persist-credentials to false',
        severity: 'high',
        reachability: 'unknown',
        location: path,
      });
    }
  }
  if (typeof record.run === 'string' && /\$\{\{\s*secrets\./i.test(record.run)) {
    findings.push({
      ecosystem: 'workflow',
      id: 'workflow:secret-in-run',
      title: 'Secrets must not be interpolated directly into run scripts',
      severity: 'high',
      reachability: 'unknown',
      location: path,
    });
  }
  if (record.secrets === 'inherit') {
    findings.push({
      ecosystem: 'workflow',
      id: 'workflow:secrets-inherit',
      title: 'Reusable workflows must not inherit all secrets',
      severity: 'high',
      reachability: 'unknown',
      location: path,
    });
  }
}

export function checkWorkflow(path: string, doc: unknown, documents: Map<string, unknown>): Finding[] {
  const findings: Finding[] = [];
  const workflow = asRecord(doc);
  if (!workflow) {
    findings.push({
      ecosystem: 'workflow',
      id: 'workflow:invalid',
      title: 'Workflow document must be a mapping',
      severity: 'high',
      reachability: 'unknown',
      location: path,
    });
    return findings;
  }
  const triggers = workflow.on;
  const events = typeof triggers === 'string' ? [triggers] : Array.isArray(triggers) ? triggers : Object.keys(asRecord(triggers) ?? {});
  if (events.includes('pull_request_target')) {
    findings.push({
      ecosystem: 'workflow',
      id: 'workflow:pull-request-target',
      title: 'pull_request_target is forbidden',
      severity: 'high',
      reachability: 'unknown',
      location: path,
    });
  }
  if (!readOnly(workflow.permissions)) {
    findings.push({
      ecosystem: 'workflow',
      id: 'workflow:write-permission',
      title: 'Workflow must declare explicit read-only permissions',
      severity: 'high',
      reachability: 'unknown',
      location: path,
    });
  }
  const publicationWorkflow = path === '.github/workflows/release.yml' || path === '.github/workflows/nightly.yml';
  const jobs = asRecord(workflow.jobs) ?? {};
  for (const [name, jobValue] of Object.entries(jobs)) {
    const job = asRecord(jobValue);
    if (!job) continue;
    const jobPath = `${path}#jobs.${name}`;
    const publication = publicationWorkflow && name === 'publish';
    const nightReport = path === '.github/workflows/nightly-checks.yml' && name === 'mutation' &&
      sameObject(job.permissions, {contents: 'read', issues: 'write'}) &&
      job.if === "github.repository == 'Security-Society-at-LSU/omgui' && github.ref == 'refs/heads/main'" &&
      events.length > 0 && events.every(event => event === 'schedule' || event === 'workflow_dispatch');
    if (publication) {
      const gate = typeof job.if === 'string' && job.if.includes("github.repository == 'Security-Society-at-LSU/omgui'") &&
        job.if.includes("github.ref == 'refs/heads/main'") && !events.includes('pull_request');
      if (!sameObject(job.permissions, publicationPermissions) || !gate) {
        findings.push({
          ecosystem: 'workflow',
          id: 'workflow:publication-permissions',
          title: 'Publication job must keep exact least-privilege permissions and a protected gate',
          severity: 'high',
          reachability: 'unknown',
          location: jobPath,
        });
      }
    } else if (job.permissions !== undefined && !readOnly(job.permissions) && !nightReport) {
      findings.push({
        ecosystem: 'workflow',
        id: 'workflow:write-permission',
        title: 'Workflow job must declare read-only permissions',
        severity: 'high',
        reachability: 'unknown',
        location: jobPath,
      });
    }
    if (typeof job.uses === 'string') {
      const error = checkUses(job.uses, documents, true);
      if (error) {
        findings.push({
          ecosystem: 'workflow',
          id: 'workflow:unpinned-action',
          title: error,
          severity: 'high',
          reachability: 'unknown',
          location: jobPath,
        });
      }
    }
    if (job.secrets === 'inherit') {
      findings.push({
        ecosystem: 'workflow',
        id: 'workflow:secrets-inherit',
        title: 'Reusable workflows must not inherit all secrets',
        severity: 'high',
        reachability: 'unknown',
        location: jobPath,
      });
    }
    const containers: unknown[] = [job.container, ...Object.values(asRecord(job.services) ?? {})];
    for (const container of containers) {
      const record = asRecord(container);
      const image = typeof container === 'string' ? container : record?.image;
      if (typeof image === 'string' && !image.includes('@sha256:')) {
        findings.push({
          ecosystem: 'workflow',
          id: 'workflow:unpinned-container',
          title: `Container image must be pinned by digest: ${image}`,
          severity: 'high',
          reachability: 'unknown',
          location: jobPath,
        });
      }
    }
    for (const step of asArray(job.steps)) checkStep(step, jobPath, documents, findings);
  }
  return findings;
}

export function checkAction(path: string, doc: unknown, documents: Map<string, unknown>): Finding[] {
  const findings: Finding[] = [];
  const action = asRecord(doc);
  if (!action) return findings;
  const runs = asRecord(action.runs) ?? {};
  for (const step of asArray(runs.steps)) checkStep(step, path, documents, findings);
  return findings;
}

export function checkDependabot(doc: unknown, lockfiles: string[]): Finding[] {
  const findings: Finding[] = [];
  const config = asRecord(doc);
  const location = '.github/dependabot.yml';
  if (!config || config.version !== 2) {
    findings.push({
      ecosystem: 'workflow',
      id: 'dependabot:invalid',
      title: 'Dependabot config must be version 2',
      severity: 'high',
      reachability: 'unknown',
      location,
    });
    return findings;
  }
  const updates = asArray(config.updates).map(asRecord).filter((item): item is Document => Boolean(item));
  const covered = new Map<string, Set<string>>();
  for (const update of updates) {
    const ecosystem = typeof update['package-ecosystem'] === 'string' ? update['package-ecosystem'] : '';
    const directories = typeof update.directory === 'string' ? [update.directory] : asArray(update.directories).filter((item): item is string => typeof item === 'string');
    const key = ecosystem;
    const set = covered.get(key) ?? new Set<string>();
    directories.forEach(directory => set.add(directory));
    covered.set(key, set);
    if (typeof update['open-pull-requests-limit'] !== 'number' || !Number.isInteger(update['open-pull-requests-limit']) ||
        update['open-pull-requests-limit'] < 1 || update['open-pull-requests-limit'] > 5) {
      findings.push({
        ecosystem: 'workflow',
        id: 'dependabot:review-limit',
        title: 'Dependabot updates need an explicit open pull request limit between 1 and 5',
        severity: 'high',
        reachability: 'unknown',
        location: `${location}#${ecosystem || 'unknown'}`,
      });
    }
    const schedule = asRecord(update.schedule);
    if (!schedule || !['daily', 'weekly', 'monthly'].includes(String(schedule.interval))) {
      findings.push({
        ecosystem: 'workflow',
        id: 'dependabot:schedule',
        title: 'Dependabot updates require a bounded schedule',
        severity: 'high',
        reachability: 'unknown',
        location: `${location}#${ecosystem || 'unknown'}`,
      });
    }
    for (const [groupName, groupValue] of Object.entries(asRecord(update.groups) ?? {})) {
      const group = asRecord(groupValue);
      const types = asArray(group?.['update-types']).filter((item): item is string => typeof item === 'string');
      if (!group || !types.length || types.includes('major') || types.some(type => !['minor', 'patch'].includes(type))) {
        findings.push({
          ecosystem: 'workflow',
          id: 'dependabot:major-group',
          title: `Dependabot group ${groupName} must contain only minor and patch updates`,
          severity: 'high',
          reachability: 'unknown',
          location: `${location}#${ecosystem || 'unknown'}.groups.${groupName}`,
        });
      }
    }
  }
  for (const [ecosystem, directory] of Object.entries(requiredEcosystems)) {
    const set = covered.get(ecosystem);
    if (!set || !set.has(directory)) {
      findings.push({
        ecosystem: 'workflow',
        id: 'dependabot:missing-ecosystem',
        title: `Dependabot must cover ${ecosystem} at ${directory}`,
        severity: 'high',
        reachability: 'unknown',
        location: `${location}#${ecosystem}`,
      });
    }
  }
  const npmDirectories = covered.get('npm') ?? new Set<string>();
  for (const lockfile of lockfiles) {
    const directory = `/${posix.dirname(lockfile.replaceAll('\\', '/'))}`.replace(/^\/\.$/, '/');
    if (!npmDirectories.has(directory)) {
      findings.push({
        ecosystem: 'workflow',
        id: 'dependabot:lockfile-coverage',
        title: `Dependabot npm directory must cover lockfile ${lockfile}`,
        severity: 'high',
        reachability: 'unknown',
        location: `${location}#npm`,
      });
    }
  }
  scanAutoMerge(updates, location, findings);
  return findings;
}

export function loadWorkflowDocuments(root: string) {
  const files = globSync(['.github/workflows/*.{yml,yaml}', '.github/actions/**/action.{yml,yaml}'], {cwd: root, withFileTypes: false});
  const documents = new Map<string, unknown>();
  for (const file of files) {
    const path = file.replaceAll('\\', '/');
    const text = readFileSync(resolve(root, file), 'utf8');
    documents.set(path, parse(text));
  }
  return documents;
}

export function checkRepository(root: string): Finding[] {
  const documents = loadWorkflowDocuments(root);
  const findings: Finding[] = [];
  for (const [path, doc] of documents) {
    if (path.startsWith('.github/workflows/')) findings.push(...checkWorkflow(path, doc, documents));
    else findings.push(...checkAction(path, doc, documents));
  }
  const dependabotPath = resolve(root, '.github/dependabot.yml');
  let dependabotText: string | undefined;
  try {
    dependabotText = readFileSync(dependabotPath, 'utf8');
  } catch {
    dependabotText = undefined;
  }
  if (dependabotText === undefined) {
    findings.push({
      ecosystem: 'workflow',
      id: 'dependabot:missing',
      title: 'Dependabot configuration is required',
      severity: 'high',
      reachability: 'unknown',
      location: '.github/dependabot.yml',
    });
  } else {
    findings.push(...checkDependabot(parse(dependabotText), discoverNpmLockfiles(root)));
  }
  return findings;
}
