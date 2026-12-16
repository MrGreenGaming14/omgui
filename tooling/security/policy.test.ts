import assert from 'node:assert/strict';
import {test} from 'node:test';
import {POLICY, evaluateFindings, normalizeSeverity, parseExceptions, validateException} from './policy.ts';
import type {ExceptionRecord, Finding} from './policy.ts';

const today = '2026-12-16';

function daysAfter(days: number) {
  const date = new Date(Date.parse(`${today}T00:00:00Z`) + days * 86_400_000);
  return date.toISOString().slice(0, 10);
}

const runtimeFinding: Finding = {
  ecosystem: 'cargo',
  id: 'RUSTSEC-2026-0001',
  package: 'example',
  version: '1.0.0',
  title: 'Example advisory',
  severity: 'high',
  reachability: 'runtime',
};

function exception(overrides: Partial<ExceptionRecord> = {}): ExceptionRecord {
  return {
    id: 'RUSTSEC-2026-0001',
    ecosystem: 'cargo',
    owner: 'maintainer',
    scope: 'runtime dependency example',
    rationale: 'fix requires coordinated upgrade',
    mitigation: 'feature disabled in production',
    followUp: '#1259',
    expires: daysAfter(30),
    ...overrides,
  };
}

test('normalizes advisory severity names', () => {
  assert.equal(normalizeSeverity('MODERATE'), 'medium');
  assert.equal(normalizeSeverity('important'), 'high');
  assert.equal(normalizeSeverity('critical'), 'critical');
  assert.equal(normalizeSeverity('unexpected'), 'unknown');
  assert.equal(normalizeSeverity(undefined), 'unknown');
});

test('fails reachable high, critical and unknown findings but only warns on test and build findings', () => {
  const findings: Finding[] = [
    runtimeFinding,
    {...runtimeFinding, id: 'RUSTSEC-2026-0002', severity: 'unknown'},
    {...runtimeFinding, id: 'RUSTSEC-2026-0003', severity: 'medium'},
    {...runtimeFinding, id: 'RUSTSEC-2026-0004', reachability: 'test'},
    {...runtimeFinding, id: 'RUSTSEC-2026-0005', reachability: 'build'},
    {...runtimeFinding, id: 'RUSTSEC-2026-0006', reachability: 'module', severity: 'critical'},
  ];
  const result = evaluateFindings(findings, [], {today});
  assert.deepEqual(result.failures.map(item => item.id), ['RUSTSEC-2026-0001', 'RUSTSEC-2026-0002']);
  assert.deepEqual(result.warnings.map(item => item.id), ['RUSTSEC-2026-0003', 'RUSTSEC-2026-0004', 'RUSTSEC-2026-0005', 'RUSTSEC-2026-0006']);
});

test('marks applicable KEV entries as failures even below high severity', () => {
  const finding: Finding = {...runtimeFinding, severity: 'medium', aliases: ['CVE-2026-1234']};
  const result = evaluateFindings([finding], [], {today, kev: new Set(['cve-2026-1234'])});
  assert.equal(result.failures.length, 1);
  assert.equal(result.failures[0].kev, true);
  assert.match(result.failures[0].reason, /KEV/);
  const testOnly = evaluateFindings([{...finding, reachability: 'test'}], [], {today, kev: new Set(['CVE-2026-1234'])});
  assert.equal(testOnly.failures.length, 0);
  assert.equal(testOnly.warnings.length, 1);
});

test('active time-limited exceptions waive failures without turning them into passes', () => {
  const result = evaluateFindings([runtimeFinding], [exception()], {today});
  assert.equal(result.failures.length, 0);
  assert.equal(result.warnings.length, 0);
  assert.equal(result.waived.length, 1);
  assert.equal(result.waived[0].outcome, 'waived');
  assert.equal(result.waived[0].exception?.owner, 'maintainer');
  assert.equal(result.waived[0].exception?.expires, daysAfter(30));
  assert.equal(result.invalidExceptions.length, 0);
  assert.equal(result.unusedExceptions.length, 0);
});

test('rejects expired, overlong and incomplete exceptions and keeps findings failing', () => {
  const expired = evaluateFindings([runtimeFinding], [exception({expires: daysAfter(-1)})], {today});
  assert.equal(expired.failures.length, 1);
  assert.equal(expired.waived.length, 0);
  assert.match(expired.invalidExceptions.join('\n'), /expired/);
  const overlong = evaluateFindings([runtimeFinding], [exception({expires: daysAfter(POLICY.maxExceptionDays + 1)})], {today});
  assert.equal(overlong.failures.length, 1);
  assert.match(overlong.invalidExceptions.join('\n'), /maximum/);
  const incomplete = evaluateFindings([runtimeFinding], [exception({owner: ' ', mitigation: ''})], {today});
  assert.equal(incomplete.failures.length, 1);
  assert.match(incomplete.invalidExceptions.join('\n'), /owner is required/);
  assert.match(incomplete.invalidExceptions.join('\n'), /mitigation is required/);
  const secretFinding: Finding = {...runtimeFinding, ecosystem: 'secret', id: 'github-token'};
  const secretException = evaluateFindings([secretFinding], [exception({ecosystem: 'secret' as never, id: 'github-token'})], {today});
  assert.equal(secretException.failures.length, 1);
  assert.match(secretException.invalidExceptions.join('\n'), /not accepted/);
});

test('reports unused, expiring and duplicate exceptions', () => {
  const unused = evaluateFindings([runtimeFinding], [exception({id: 'RUSTSEC-2026-9999'})], {today});
  assert.equal(unused.failures.length, 1);
  assert.equal(unused.unusedExceptions.length, 1);
  const expiring = evaluateFindings([runtimeFinding], [exception({expires: daysAfter(5)})], {today});
  assert.equal(expiring.waived.length, 1);
  assert.equal(expiring.expiringExceptions.length, 1);
  const duplicate = parseExceptions(JSON.stringify({version: 1, exceptions: [exception(), exception()]}), today);
  assert.equal(duplicate.exceptions.length, 1);
  assert.match(duplicate.invalid.join('\n'), /duplicate/);
  assert.match(validateException({...exception(), expires: '2026-02-30'}, today).join('\n'), /valid YYYY-MM-DD/);
  assert.throws(() => parseExceptions(JSON.stringify({version: 2, exceptions: []}), today), /version/);
  assert.throws(() => parseExceptions('{}', today), /version/);
});
