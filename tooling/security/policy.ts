export type Ecosystem = 'cargo' | 'go' | 'npm' | 'workflow' | 'secret';
export type DependencyEcosystem = 'cargo' | 'go' | 'npm';
export type Severity = 'critical' | 'high' | 'medium' | 'low' | 'info' | 'unknown';
export type Reachability = 'runtime' | 'test' | 'build' | 'development' | 'module' | 'package' | 'unknown';
export type Outcome = 'fail' | 'warn' | 'waived';

export interface Finding {
  ecosystem: Ecosystem;
  id: string;
  package?: string;
  version?: string;
  title: string;
  severity: Severity;
  reachability: Reachability;
  aliases?: string[];
  kev?: boolean;
  location?: string;
  fixedVersion?: string;
  advisoryUrl?: string;
}

export interface ExceptionRecord {
  id: string;
  ecosystem: DependencyEcosystem;
  owner: string;
  scope: string;
  rationale: string;
  mitigation: string;
  followUp: string;
  expires: string;
  package?: string;
}

export interface ClassifiedFinding extends Finding {
  outcome: Outcome;
  reason: string;
  exception?: Pick<ExceptionRecord, 'id' | 'owner' | 'expires' | 'scope'>;
}

export interface Evaluation {
  findings: ClassifiedFinding[];
  failures: ClassifiedFinding[];
  warnings: ClassifiedFinding[];
  waived: ClassifiedFinding[];
  invalidExceptions: string[];
  unusedExceptions: ExceptionRecord[];
  expiringExceptions: string[];
}

export const POLICY = {
  maxExceptionDays: 90,
  warnExceptionDays: 14,
  failReachableSeverities: ['critical', 'high', 'unknown'] as Severity[],
  failKevReachability: ['runtime', 'build', 'package', 'unknown'] as Reachability[],
  dependencyEcosystems: ['cargo', 'go', 'npm'] as DependencyEcosystem[],
  severityCriteria: {
    critical: 'Reachable runtime or build finding rated CVSS 9.0 or higher, or any applicable KEV entry.',
    high: 'Reachable runtime or build finding rated CVSS 7.0 to 8.9, or reachable finding with unknown severity.',
    medium: 'Reachable runtime finding rated CVSS 4.0 to 6.9; reported and tracked.',
    low: 'Reachable runtime finding rated CVSS 0.1 to 3.9; reported and tracked.',
    info: 'Informational finding; reported without blocking.',
  },
} as const;

const severityMap: Record<string, Severity> = {
  critical: 'critical',
  high: 'high',
  important: 'high',
  moderate: 'medium',
  medium: 'medium',
  low: 'low',
  info: 'info',
  informational: 'info',
  none: 'info',
  unknown: 'unknown',
};

export function normalizeSeverity(value: unknown): Severity {
  if (typeof value !== 'string') return 'unknown';
  return severityMap[value.trim().toLowerCase()] ?? 'unknown';
}

const dependencyEcosystems = new Set<string>(POLICY.dependencyEcosystems);
const requiredFields: (keyof ExceptionRecord)[] = ['id', 'ecosystem', 'owner', 'scope', 'rationale', 'mitigation', 'followUp', 'expires'];

export function parseDate(value: string): number | undefined {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(value)) return undefined;
  const time = Date.parse(`${value}T00:00:00Z`);
  if (!Number.isFinite(time)) return undefined;
  if (new Date(time).toISOString().slice(0, 10) !== value) return undefined;
  return time;
}

export function todayIso(now = new Date()): string {
  return now.toISOString().slice(0, 10);
}

function dayDifference(from: string, to: string): number {
  const start = parseDate(from);
  const end = parseDate(to);
  if (start === undefined || end === undefined) return Number.NaN;
  return Math.round((end - start) / 86_400_000);
}

export function validateException(record: unknown, today = todayIso()): string[] {
  if (!record || typeof record !== 'object' || Array.isArray(record)) return ['exception must be an object'];
  const value = record as Record<string, unknown>;
  const errors: string[] = [];
  const label = typeof value.id === 'string' && value.id ? value.id : 'exception';
  for (const field of requiredFields) {
    if (typeof value[field] !== 'string' || !(value[field] as string).trim()) errors.push(`${label}: ${field} is required`);
  }
  if (typeof value.ecosystem === 'string' && !dependencyEcosystems.has(value.ecosystem)) {
    errors.push(`${label}: exceptions are not accepted for ${value.ecosystem} findings`);
  }
  if (value.package !== undefined && (typeof value.package !== 'string' || !value.package.trim())) {
    errors.push(`${label}: package must be a non-empty string when present`);
  }
  if (typeof value.expires === 'string') {
    const expires = parseDate(value.expires);
    if (expires === undefined) {
      errors.push(`${label}: expires must be a valid YYYY-MM-DD date`);
    } else {
      const remaining = dayDifference(today, value.expires);
      if (remaining < 0) errors.push(`${label}: expired on ${value.expires}`);
      else if (remaining > POLICY.maxExceptionDays) {
        errors.push(`${label}: expires ${value.expires} exceeds the ${POLICY.maxExceptionDays}-day maximum`);
      }
    }
  }
  return errors;
}

export function parseExceptions(text: string, today = todayIso()) {
  const data: unknown = JSON.parse(text);
  if (!data || typeof data !== 'object' || Array.isArray(data)) throw new Error('exceptions file must contain an object');
  const document = data as {version?: unknown; exceptions?: unknown};
  if (document.version !== 1) throw new Error('exceptions file version must be 1');
  if (!Array.isArray(document.exceptions)) throw new Error('exceptions must be an array');
  const invalid: string[] = [];
  const exceptions: ExceptionRecord[] = [];
  const seen = new Set<string>();
  for (const item of document.exceptions) {
    const errors = validateException(item, today);
    if (errors.length) {
      invalid.push(...errors);
      continue;
    }
    const record = item as ExceptionRecord;
    const key = `${record.ecosystem}:${record.id}:${record.package ?? '*'}`;
    if (seen.has(key)) {
      invalid.push(`${record.id}: duplicate exception for ${key}`);
      continue;
    }
    seen.add(key);
    exceptions.push(record);
  }
  return {exceptions, invalid};
}

function matchesException(exception: ExceptionRecord, finding: Finding) {
  if (exception.ecosystem !== finding.ecosystem) return false;
  if (exception.id !== finding.id && !(finding.aliases ?? []).includes(exception.id)) return false;
  if (exception.package && exception.package !== finding.package) return false;
  return true;
}

function matchesKev(finding: Finding, kev: Set<string>) {
  if (finding.kev) return true;
  const ids = [finding.id, ...(finding.aliases ?? [])];
  return ids.some(id => kev.has(id.toUpperCase()));
}

function baseOutcome(finding: Finding): {outcome: Outcome; reason: string} {
  if (finding.ecosystem === 'secret') return {outcome: 'fail', reason: 'credential disclosure detected'};
  if (finding.ecosystem === 'workflow') return {outcome: 'fail', reason: 'workflow security policy violation'};
  if (finding.kev && (POLICY.failKevReachability as readonly Reachability[]).includes(finding.reachability)) {
    return {outcome: 'fail', reason: `KEV-listed ${finding.reachability} finding requires remediation`};
  }
  const reachable = finding.reachability === 'runtime' || finding.reachability === 'build' || finding.reachability === 'unknown';
  if (reachable) {
    if ((POLICY.failReachableSeverities as readonly Severity[]).includes(finding.severity)) {
      return {outcome: 'fail', reason: `reachable ${finding.reachability} ${finding.severity}-severity finding`};
    }
    return {outcome: 'warn', reason: `reachable ${finding.reachability} ${finding.severity}-severity finding`};
  }
  return {outcome: 'warn', reason: `non-runtime ${finding.reachability} ${finding.severity}-severity finding`};
}

export function evaluateFindings(findings: Finding[], exceptions: ExceptionRecord[], options: {today?: string; kev?: Set<string>} = {}): Evaluation {
  const today = options.today ?? todayIso();
  const kev = new Set([...(options.kev ?? [])].map(id => id.toUpperCase()));
  const invalidExceptions: string[] = [];
  const validExceptions: ExceptionRecord[] = [];
  const expiringExceptions: string[] = [];
  const seen = new Set<string>();
  for (const exception of exceptions) {
    const errors = validateException(exception, today);
    if (errors.length) {
      invalidExceptions.push(...errors);
      continue;
    }
    const key = `${exception.ecosystem}:${exception.id}:${exception.package ?? '*'}`;
    if (seen.has(key)) {
      invalidExceptions.push(`${exception.id}: duplicate exception for ${key}`);
      continue;
    }
    seen.add(key);
    validExceptions.push(exception);
    const remaining = dayDifference(today, exception.expires);
    if (remaining <= POLICY.warnExceptionDays) expiringExceptions.push(`${exception.id} expires ${exception.expires}`);
  }
  const used = new Set<ExceptionRecord>();
  const classified = findings.map(finding => {
    const marked = {...finding, kev: matchesKev(finding, kev)};
    const outcome = baseOutcome(marked);
    const exception = validExceptions.find(item => matchesException(item, marked));
    if (exception && outcome.outcome === 'fail') {
      used.add(exception);
      return {
        ...marked,
        outcome: 'waived' as Outcome,
        reason: `time-limited exception owned by ${exception.owner} until ${exception.expires}`,
        exception: {id: exception.id, owner: exception.owner, expires: exception.expires, scope: exception.scope},
      };
    }
    return {...marked, ...outcome};
  });
  const unusedExceptions = validExceptions.filter(exception => !used.has(exception));
  const failures = classified.filter(item => item.outcome === 'fail');
  const warnings = classified.filter(item => item.outcome === 'warn');
  const waived = classified.filter(item => item.outcome === 'waived');
  return {findings: classified, failures, warnings, waived, invalidExceptions, unusedExceptions, expiringExceptions};
}

export function reportSummary(evaluation: Evaluation) {
  return {
    total: evaluation.findings.length,
    failures: evaluation.failures.length,
    warnings: evaluation.warnings.length,
    waived: evaluation.waived.length,
    invalidExceptions: evaluation.invalidExceptions.length,
    unusedExceptions: evaluation.unusedExceptions.length,
  };
}
