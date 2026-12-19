import {spawnSync} from 'node:child_process';
import {readFileSync} from 'node:fs';
import {dirname, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {parseArgs} from 'node:util';
import {discoverNpmLockfiles, parseCargoAudit, parseGovulncheck, parseNpmAudit} from './dependencies.ts';
import {POLICY, evaluateFindings, parseExceptions, reportSummary, todayIso} from './policy.ts';
import type {ExceptionRecord, Finding} from './policy.ts';
import {scanRepository} from './secrets.ts';
import {checkRepository} from './workflows.ts';

function loadKev(path: string | undefined) {
  if (!path) return new Set<string>();
  const data: unknown = JSON.parse(readFileSync(path, 'utf8'));
  const record = data && typeof data === 'object' && !Array.isArray(data) ? data as Record<string, unknown> : undefined;
  if (!record || !Array.isArray(record.vulnerabilities)) throw new Error('KEV feed is missing vulnerabilities');
  const ids = new Set<string>();
  for (const item of record.vulnerabilities) {
    if (item && typeof item === 'object' && typeof (item as Record<string, unknown>).cveID === 'string') {
      ids.add(((item as Record<string, unknown>).cveID as string).toUpperCase());
    }
  }
  if (!ids.size) throw new Error('KEV feed contained no CVE entries');
  return ids;
}

function checkToolStatus(status: number | undefined, label: string) {
  if (status !== undefined && status !== 0 && status !== 1) {
    throw new Error(`${label} exited with status ${status}`);
  }
}

function parseStatus(value: string | undefined, label: string) {
  if (value === undefined) return undefined;
  const status = Number(value);
  if (!Number.isInteger(status) || status < 0) throw new Error(`${label} status must be a non-negative integer`);
  return status;
}

function run() {
  const {values, positionals} = parseArgs({
    allowPositionals: true,
    options: {
      root: {type: 'string'},
      input: {type: 'string'},
      metadata: {type: 'string'},
      tests: {type: 'string'},
      kev: {type: 'string'},
      status: {type: 'string'},
      'tests-status': {type: 'string'},
      exceptions: {type: 'string'},
    },
  });
  const command = positionals[0];
  if (!command) throw new Error('expected a check command: secrets, workflows, cargo, go or npm-audit');
  const root = resolve(values.root ?? '.');
  const today = todayIso();
  const exceptionsPath = values.exceptions ?? fileURLToPath(new URL('./exceptions.json', import.meta.url));
  const parsedExceptions = parseExceptions(readFileSync(exceptionsPath, 'utf8'), today);
  const kev = loadKev(values.kev);
  let findings: Finding[] = [];
  if (command === 'secrets') {
    findings = scanRepository(root);
  } else if (command === 'workflows') {
    findings = checkRepository(root);
  } else if (command === 'cargo') {
    if (!values.input) throw new Error('cargo check requires --input');
    const status = parseStatus(values.status, 'cargo audit');
    checkToolStatus(status, 'cargo audit');
    findings = parseCargoAudit(readFileSync(values.input, 'utf8'), values.metadata ? readFileSync(values.metadata, 'utf8') : undefined);
    if (status && !findings.length) throw new Error('cargo audit exited nonzero without findings');
  } else if (command === 'go') {
    if (!values.input) throw new Error('go check requires --input');
    const status = parseStatus(values.status, 'govulncheck runtime');
    const testsStatus = parseStatus(values['tests-status'], 'govulncheck tests');
    checkToolStatus(status, 'govulncheck runtime');
    checkToolStatus(testsStatus, 'govulncheck tests');
    findings = parseGovulncheck(readFileSync(values.input, 'utf8'), values.tests ? readFileSync(values.tests, 'utf8') : undefined);
    if ((status || testsStatus) && !findings.length) throw new Error('govulncheck exited nonzero without findings');
  } else if (command === 'npm-audit') {
    const lockfiles = discoverNpmLockfiles(root);
    if (!lockfiles.length) throw new Error('no npm lockfiles discovered');
    const npm = process.platform === 'win32' ? 'npm.cmd' : 'npm';
    for (const lockfile of lockfiles) {
      const lockfilePath = resolve(root, lockfile);
      const lockfileData: unknown = JSON.parse(readFileSync(lockfilePath, 'utf8'));
      const result = spawnSync(npm, ['audit', '--json', '--package-lock-only'], {
        cwd: dirname(lockfilePath),
        encoding: 'utf8',
        maxBuffer: 64 * 1024 * 1024,
        shell: process.platform === 'win32',
      });
      if (result.error) throw result.error;
      checkToolStatus(result.status ?? undefined, `npm audit (${lockfile})`);
      const parsed = parseNpmAudit(String(result.stdout ?? ''), lockfile, lockfileData);
      if (result.status && !parsed.length) throw new Error(`npm audit exited nonzero without findings for ${lockfile}`);
      findings.push(...parsed);
    }
  } else {
    throw new Error(`unknown check command: ${command}`);
  }
  const evaluation = evaluateFindings(findings, parsedExceptions.exceptions as ExceptionRecord[], {today, kev});
  evaluation.invalidExceptions.unshift(...parsedExceptions.invalid);
  const report = {
    command,
    policy: {
      maxExceptionDays: POLICY.maxExceptionDays,
      warnExceptionDays: POLICY.warnExceptionDays,
      failReachableSeverities: POLICY.failReachableSeverities,
      failKevReachability: POLICY.failKevReachability,
      severityCriteria: POLICY.severityCriteria,
    },
    summary: reportSummary(evaluation),
    invalidExceptions: evaluation.invalidExceptions,
    unusedExceptions: evaluation.unusedExceptions.map(item => ({id: item.id, ecosystem: item.ecosystem, owner: item.owner, expires: item.expires})),
    expiringExceptions: evaluation.expiringExceptions,
    findings: evaluation.findings,
  };
  process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
  for (const finding of evaluation.failures) {
    console.error(`${finding.ecosystem} ${finding.id} ${finding.package ?? ''} ${finding.location ?? ''}: ${finding.reason}`);
  }
  for (const error of evaluation.invalidExceptions) console.error(`exception: ${error}`);
  for (const warning of evaluation.expiringExceptions) console.error(`warning: ${warning}`);
  for (const exception of evaluation.unusedExceptions) console.error(`warning: unused exception ${exception.id}`);
  if (evaluation.failures.length || evaluation.invalidExceptions.length) process.exitCode = 1;
}

try {
  run();
} catch (error) {
  console.error(`security check error: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
}
