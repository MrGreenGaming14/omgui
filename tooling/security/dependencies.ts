import {readdirSync} from 'node:fs';
import {join} from 'node:path';
import {normalizeSeverity} from './policy.ts';
import type {Finding, Reachability, Severity} from './policy.ts';

type Document = Record<string, unknown>;

function asRecord(value: unknown) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  return value as Document;
}

function asArray(value: unknown) {
  if (!Array.isArray(value)) return [];
  return value;
}

function stringList(value: unknown) {
  return asArray(value).filter((item): item is string => typeof item === 'string');
}

export function cvssScore(vector: string): number | undefined {
  if (!/^CVSS:3\.[01]\//.test(vector)) return undefined;
  const metrics = new Map<string, string>();
  for (const part of vector.split('/').slice(1)) {
    const [key, value] = part.split(':');
    if (!key || !value) return undefined;
    metrics.set(key, value);
  }
  const av = ({N: 0.85, A: 0.62, L: 0.55, P: 0.2} as Record<string, number | undefined>)[metrics.get('AV') ?? ''];
  const ac = ({L: 0.77, H: 0.44} as Record<string, number | undefined>)[metrics.get('AC') ?? ''];
  const ui = ({N: 0.85, R: 0.62} as Record<string, number | undefined>)[metrics.get('UI') ?? ''];
  const scope = metrics.get('S');
  const prTable = scope === 'C' ? {N: 0.85, L: 0.68, H: 0.5} : {N: 0.85, L: 0.62, H: 0.27};
  const pr = (prTable as Record<string, number | undefined>)[metrics.get('PR') ?? ''];
  const cia = ({H: 0.56, L: 0.22, N: 0} as Record<string, number | undefined>);
  const confidentiality = cia[metrics.get('C') ?? ''];
  const integrity = cia[metrics.get('I') ?? ''];
  const availability = cia[metrics.get('A') ?? ''];
  if (av === undefined || ac === undefined || ui === undefined || pr === undefined ||
      confidentiality === undefined || integrity === undefined || availability === undefined ||
      (scope !== 'U' && scope !== 'C')) {
    return undefined;
  }
  const exploitability = 8.22 * av * ac * pr * ui;
  const iscBase = 1 - (1 - confidentiality) * (1 - integrity) * (1 - availability);
  const impact = scope === 'U' ? 6.42 * iscBase : 7.52 * (iscBase - 0.029) - 3.25 * Math.pow(iscBase - 0.02, 15);
  if (impact <= 0) return 0;
  const raw = scope === 'U' ? Math.min(impact + exploitability, 10) : Math.min(1.08 * (impact + exploitability), 10);
  return Math.ceil(raw * 10 - 1e-9) / 10;
}

export function cvssSeverity(vector: string): Severity {
  const score = cvssScore(vector);
  if (score === undefined) return 'unknown';
  if (score >= 9) return 'critical';
  if (score >= 7) return 'high';
  if (score >= 4) return 'medium';
  if (score > 0) return 'low';
  return 'info';
}

export function parseCargoScopes(metadata: unknown): Map<string, Reachability> {
  const document = asRecord(metadata);
  const packages = asArray(document?.packages).map(asRecord).filter((item): item is Document => Boolean(item));
  const resolve = asRecord(document?.resolve);
  const nodes = asArray(resolve?.nodes).map(asRecord).filter((item): item is Document => Boolean(item));
  const packageInfo = new Map<string, {name: string; version: string}>();
  for (const pkg of packages) {
    if (typeof pkg.id === 'string' && typeof pkg.name === 'string') {
      packageInfo.set(pkg.id, {name: pkg.name, version: typeof pkg.version === 'string' ? pkg.version : ''});
    }
  }
  const adjacency = new Map<string, {pkg: string; kind: 'runtime' | 'build' | 'test'}[]>();
  for (const node of nodes) {
    if (typeof node.id !== 'string') continue;
    const edges: {pkg: string; kind: 'runtime' | 'build' | 'test'}[] = [];
    for (const dep of asArray(node.deps)) {
      const record = asRecord(dep);
      if (!record || typeof record.pkg !== 'string') continue;
      const kinds = asArray(record.dep_kinds).map(asRecord).filter((item): item is Document => Boolean(item));
      if (!kinds.length) kinds.push({kind: null});
      for (const kindRecord of kinds) {
        const kind = kindRecord.kind;
        edges.push({pkg: record.pkg, kind: kind === 'build' ? 'build' : kind === 'dev' ? 'test' : 'runtime'});
      }
    }
    adjacency.set(node.id, edges);
  }
  const roots = stringList(document?.workspace_members);
  const reached = new Map<string, Set<'runtime' | 'build' | 'test'>>();
  const queue: [string, 'runtime' | 'build' | 'test'][] = roots.map((root): [string, 'runtime'] => [root, 'runtime']);
  while (queue.length) {
    const [id, state] = queue.shift()!;
    const states = reached.get(id) ?? new Set<'runtime' | 'build' | 'test'>();
    if (states.has(state)) continue;
    states.add(state);
    reached.set(id, states);
    for (const edge of adjacency.get(id) ?? []) {
      let next = state;
      if (edge.kind === 'build' && state !== 'test') next = 'build';
      if (edge.kind === 'test' && state !== 'build') next = 'test';
      queue.push([edge.pkg, next]);
    }
  }
  const scopes = new Map<string, Reachability>();
  for (const [id, states] of reached) {
    const info = packageInfo.get(id);
    if (!info) continue;
    const reachability: Reachability = states.has('runtime') ? 'runtime' : states.has('build') ? 'build' : 'test';
    scopes.set(`${info.name}@${info.version}`, reachability);
    if (!scopes.has(info.name)) scopes.set(info.name, reachability);
  }
  return scopes;
}

export function parseCargoAudit(text: string, metadata?: unknown): Finding[] {
  const report = asRecord(JSON.parse(text));
  const vulnerabilities = asRecord(report?.vulnerabilities);
  if (!report || !vulnerabilities || !Array.isArray(vulnerabilities.list)) {
    throw new Error('cargo audit report is missing vulnerabilities.list');
  }
  const parsedMetadata = typeof metadata === 'string' ? JSON.parse(metadata) : metadata;
  const scopes = parsedMetadata ? parseCargoScopes(parsedMetadata) : new Map<string, Reachability>();
  const findings: Finding[] = [];
  for (const item of asArray(vulnerabilities.list)) {
    const vulnerability = asRecord(item);
    const advisory = asRecord(vulnerability?.advisory);
    const pkg = asRecord(vulnerability?.package);
    if (!advisory || typeof advisory.id !== 'string') throw new Error('cargo audit vulnerability is missing an advisory id');
    const packageName = typeof pkg?.name === 'string' ? pkg.name : typeof advisory.package === 'string' ? advisory.package : 'unknown';
    const version = typeof pkg?.version === 'string' ? pkg.version : undefined;
    const reachability = scopes.get(`${packageName}@${version ?? ''}`) ?? scopes.get(packageName) ?? 'unknown';
    const cvss = advisory.cvss;
    const cvssRecord = asRecord(cvss);
    const cvssVector = typeof cvss === 'string' ? cvss :
      typeof cvssRecord?.vector === 'string' ? cvssRecord.vector :
      typeof cvssRecord?.score === 'string' ? cvssRecord.score : undefined;
    const severity = cvssVector ? cvssSeverity(cvssVector) : normalizeSeverity(advisory.severity ?? cvssRecord?.severity);
    const patched = stringList(asRecord(vulnerability?.versions)?.patched);
    findings.push({
      ecosystem: 'cargo',
      id: advisory.id,
      package: packageName,
      version,
      title: typeof advisory.title === 'string' && advisory.title ? advisory.title : `${advisory.id} affects ${packageName}`,
      severity,
      reachability,
      aliases: stringList(advisory.aliases),
      fixedVersion: patched[0],
      advisoryUrl: typeof advisory.url === 'string' ? advisory.url : undefined,
      location: 'Cargo.lock',
    });
  }
  const warnings = asRecord(report.warnings) ?? {};
  for (const [kind, entries] of Object.entries(warnings)) {
    for (const entry of asArray(entries)) {
      const warning = asRecord(entry);
      const pkg = asRecord(warning?.package);
      const advisory = asRecord(warning?.advisory);
      const packageName = typeof pkg?.name === 'string' ? pkg.name : 'unknown';
      const version = typeof pkg?.version === 'string' ? pkg.version : undefined;
      const id = typeof advisory?.id === 'string' ? advisory.id : `cargo-${kind}-${packageName}`;
      const severity: Severity = kind === 'unsound' ? 'high' : kind === 'yanked' || kind === 'unmaintained' ? 'medium' : 'low';
      const title = typeof advisory?.title === 'string' && advisory.title ? `${kind}: ${advisory.title}` : `${kind}: ${packageName}`;
      findings.push({
        ecosystem: 'cargo',
        id,
        package: packageName,
        version,
        title,
        severity,
        reachability: scopes.get(`${packageName}@${version ?? ''}`) ?? scopes.get(packageName) ?? 'unknown',
        aliases: stringList(advisory?.aliases),
        advisoryUrl: typeof advisory?.url === 'string' ? advisory.url : undefined,
        location: 'Cargo.lock',
      });
    }
  }
  return findings;
}

function parseGovulnStream(text: string) {
  if (!text.trim()) throw new Error('govulncheck output is empty');
  const messages: Document[] = [];
  let start = -1;
  let depth = 0;
  let inString = false;
  let escaped = false;
  for (let index = 0; index < text.length; index++) {
    const char = text[index];
    if (start === -1) {
      if (/\s/.test(char)) continue;
      if (char !== '{') throw new Error('govulncheck output is not a JSON message stream');
      start = index;
      depth = 0;
      inString = false;
      escaped = false;
    }
    if (inString) {
      if (escaped) escaped = false;
      else if (char === '\\') escaped = true;
      else if (char === '"') inString = false;
      continue;
    }
    if (char === '"') inString = true;
    else if (char === '{') depth++;
    else if (char === '}') {
      depth--;
      if (depth === 0) {
        const value = asRecord(JSON.parse(text.slice(start, index + 1)));
        if (value) messages.push(value);
        start = -1;
      } else if (depth < 0) throw new Error('govulncheck output has unbalanced JSON');
    }
  }
  if (start !== -1) throw new Error('govulncheck output has incomplete JSON');
  const config = messages.map(message => asRecord(message.config)).find(Boolean);
  if (!config) throw new Error('govulncheck output is missing its config message');
  if (config.scan_level !== 'symbol') throw new Error('govulncheck requires a symbol-level scan');
  const osv = new Map<string, Document>();
  const findings = new Map<string, Document[]>();
  for (const message of messages) {
    const entry = asRecord(message.osv);
    if (entry && typeof entry.id === 'string') osv.set(entry.id, entry);
    const finding = asRecord(message.finding);
    if (finding && typeof finding.osv === 'string') {
      const list = findings.get(finding.osv) ?? [];
      list.push(finding);
      findings.set(finding.osv, list);
    }
  }
  return {osv, findings};
}

function traceLevel(findings: Document[] | undefined): 'module' | 'package' | 'symbol' {
  let level: 'module' | 'package' = 'module';
  for (const finding of findings ?? []) {
    const frame = asRecord(asArray(finding.trace)[0]);
    if (!frame?.module) throw new Error('govulncheck finding has no module trace');
    if (frame.function) return 'symbol';
    if (frame.package) level = 'package';
  }
  return level;
}

function govulnSeverity(entry: Document | undefined): Severity {
  if (!entry) return 'unknown';
  const databaseSpecific = asRecord(entry.database_specific);
  const ecosystemSpecific = asRecord(entry.ecosystem_specific);
  const direct = databaseSpecific?.severity ?? ecosystemSpecific?.severity ?? entry.severity;
  if (typeof direct === 'string') {
    if (direct.startsWith('CVSS:')) return cvssSeverity(direct);
    return normalizeSeverity(direct);
  }
  for (const item of asArray(entry.severity)) {
    const record = asRecord(item);
    if (record && typeof record.score === 'string' && record.score.startsWith('CVSS:')) return cvssSeverity(record.score);
  }
  return 'unknown';
}

export function parseGovulncheck(runtimeText: string, testsText?: string): Finding[] {
  const runtime = parseGovulnStream(runtimeText);
  const tests = testsText === undefined ? undefined : parseGovulnStream(testsText);
  const ids = new Set([...runtime.findings.keys(), ...(tests?.findings.keys() ?? [])]);
  const findings: Finding[] = [];
  for (const id of [...ids].sort()) {
    const runtimeFindings = runtime.findings.get(id);
    const testFindings = tests?.findings.get(id);
    const runtimeLevel = traceLevel(runtimeFindings);
    const testLevel = traceLevel(testFindings);
    const reachability: Reachability = runtimeLevel === 'symbol' ? 'runtime' : testLevel === 'symbol' ? 'test' :
      runtimeLevel === 'package' || testLevel === 'package' ? 'package' : 'module';
    const combinedFindings = [...(runtimeFindings ?? []), ...(testFindings ?? [])];
    const sourceFindings = runtimeFindings?.length ? runtimeFindings : testFindings ?? [];
    const entry = runtime.osv.get(id) ?? tests?.osv.get(id);
    const frames = sourceFindings.flatMap(finding => asArray(finding.trace).map(asRecord).filter((item): item is Document => Boolean(item)));
    const moduleFrame = frames.find(frame => typeof frame.module === 'string' && frame.module !== 'stdlib' && frame.module !== 'toolchain');
    const firstFrame = moduleFrame ?? frames[0];
    const affected = asArray(entry?.affected).map(asRecord).filter((item): item is Document => Boolean(item));
    const affectedPackage = asRecord(affected[0]?.package);
    const packageName = typeof firstFrame?.module === 'string' ? firstFrame.module :
      typeof affectedPackage?.name === 'string' ? affectedPackage.name : 'unknown';
    const version = typeof firstFrame?.version === 'string' ? firstFrame.version : undefined;
    const fixedVersion = combinedFindings.map(finding => finding.fixed_version).find((value): value is string => typeof value === 'string');
    const databaseSpecific = asRecord(entry?.database_specific);
    findings.push({
      ecosystem: 'go',
      id,
      package: packageName,
      version,
      title: typeof entry?.summary === 'string' && entry.summary ? entry.summary : `${id} affects ${packageName}`,
      severity: govulnSeverity(entry),
      reachability,
      aliases: stringList(entry?.aliases),
      fixedVersion,
      advisoryUrl: typeof databaseSpecific?.url === 'string' ? databaseSpecific.url : undefined,
      location: 'netd/go.mod',
    });
  }
  return findings;
}

export function discoverNpmLockfiles(root: string): string[] {
  const results: string[] = [];
  function visit(relative: string) {
    const directory = relative ? join(root, relative) : root;
    for (const entry of readdirSync(directory, {withFileTypes: true})) {
      if (entry.isDirectory()) {
        if (entry.name === 'node_modules' || entry.name === '.git') continue;
        visit(relative ? `${relative}/${entry.name}` : entry.name);
      } else if (entry.isFile() && (entry.name === 'package-lock.json' || entry.name === 'npm-shrinkwrap.json')) {
        results.push(relative ? `${relative}/${entry.name}` : entry.name);
      }
    }
  }
  visit('');
  return results.sort();
}

const SHIPPED_NPM_PACKAGES = new Set(['electron']);

export function parseNpmAudit(text: string, lockfilePath: string, lockfile: unknown): Finding[] {
  const report = asRecord(JSON.parse(text));
  if (!report) throw new Error('npm audit output must be an object');
  const error = asRecord(report.error);
  if (error) throw new Error(`npm audit failed: ${String(error.summary ?? error.code ?? 'unknown error')}`);
  const vulnerabilities = asRecord(report.vulnerabilities);
  if (!vulnerabilities) throw new Error('npm audit report is missing vulnerabilities');
  const packages = asRecord(asRecord(lockfile)?.packages) ?? {};
  const unique = new Map<string, Finding>();
  for (const [name, value] of Object.entries(vulnerabilities)) {
    const vulnerability = asRecord(value);
    if (!vulnerability) continue;
    const nodes = stringList(vulnerability.nodes);
    const devFlags = nodes.map(node => asRecord(packages[node])?.dev === true);
    let reachability: Reachability;
    if (SHIPPED_NPM_PACKAGES.has(name)) reachability = 'runtime';
    else if (nodes.length && devFlags.every(Boolean)) reachability = 'development';
    else if (nodes.length) reachability = 'runtime';
    else {
      const pkg = asRecord(packages[`node_modules/${name}`]);
      reachability = pkg?.dev === true ? 'development' : pkg ? 'runtime' : 'unknown';
    }
    const version = nodes.map(node => asRecord(packages[node])?.version).find(item => typeof item === 'string') ??
      asRecord(packages[`node_modules/${name}`])?.version;
    const via = asArray(vulnerability.via);
    const advisories = via.map(asRecord).filter((item): item is Document => Boolean(item));
    if (!advisories.length) {
      const viaNames = via.filter((item): item is string => typeof item === 'string');
      const finding: Finding = {
        ecosystem: 'npm',
        id: `npm:${name}`,
        package: name,
        version: typeof version === 'string' ? version : undefined,
        title: viaNames.length ? `${name} vulnerable through ${viaNames.join(', ')}` : `${name} vulnerability`,
        severity: normalizeSeverity(vulnerability.severity),
        reachability,
        location: `${lockfilePath}#${name}`,
      };
      unique.set(`${finding.id}:${name}`, finding);
      continue;
    }
    for (const advisory of advisories) {
      const url = typeof advisory.url === 'string' ? advisory.url : undefined;
      const ghsa = url ? /GHSA-[0-9a-z]{4}-[0-9a-z]{4}-[0-9a-z]{4}/i.exec(url) : undefined;
      const id = ghsa ? ghsa[0].toUpperCase() :
        typeof advisory.source === 'string' || typeof advisory.source === 'number' ? `npm-${advisory.source}` : `npm:${name}`;
      const finding: Finding = {
        ecosystem: 'npm',
        id,
        package: name,
        version: typeof version === 'string' ? version : undefined,
        title: typeof advisory.title === 'string' && advisory.title ? advisory.title : `${name} vulnerability`,
        severity: normalizeSeverity(advisory.severity ?? vulnerability.severity),
        reachability,
        advisoryUrl: url,
        location: `${lockfilePath}#${name}`,
      };
      unique.set(`${finding.id}:${name}:${finding.title}`, finding);
    }
  }
  return [...unique.values()];
}
