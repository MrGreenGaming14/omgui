import assert from 'node:assert/strict';
import {mkdirSync, mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {cvssScore, cvssSeverity, discoverNpmLockfiles, parseCargoAudit, parseCargoScopes, parseGovulncheck, parseNpmAudit} from './dependencies.ts';
import {evaluateFindings} from './policy.ts';

const today = '2026-12-16';

function ndjson(messages: unknown[]) {
  return messages.map(message => JSON.stringify(message)).join('\n');
}

test('scores CVSS v3 vectors into severity buckets', () => {
  assert.equal(cvssScore('CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H'), 9.8);
  assert.equal(cvssSeverity('CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H'), 'critical');
  assert.equal(cvssSeverity('CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:N/A:N'), 'high');
  assert.equal(cvssSeverity('CVSS:3.1/AV:P/AC:H/PR:H/UI:R/S:U/C:N/I:N/A:N'), 'info');
  assert.equal(cvssSeverity('not-a-vector'), 'unknown');
  assert.equal(cvssSeverity('CVSS:3.1/AV:X/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H'), 'unknown');
});

test('classifies cargo runtime, build and dev dependency scopes', () => {
  const metadata = {
    packages: [
      {id: 'path+root', name: 'root', version: '0.1.0'},
      {id: 'registry+rt', name: 'rt', version: '1.0.0'},
      {id: 'registry+bld', name: 'bld', version: '1.0.0'},
      {id: 'registry+blddep', name: 'blddep', version: '1.0.0'},
      {id: 'registry+dev', name: 'dev', version: '1.0.0'},
      {id: 'registry+devnormal', name: 'devnormal', version: '1.0.0'},
      {id: 'registry+shared', name: 'shared', version: '1.0.0'},
    ],
    workspace_members: ['path+root'],
    resolve: {
      nodes: [
        {id: 'path+root', deps: [
          {pkg: 'registry+rt', dep_kinds: [{kind: null}]},
          {pkg: 'registry+bld', dep_kinds: [{kind: 'build'}]},
          {pkg: 'registry+dev', dep_kinds: [{kind: 'dev'}]},
          {pkg: 'registry+shared', dep_kinds: [{kind: null}]},
        ]},
        {id: 'registry+rt', deps: []},
        {id: 'registry+bld', deps: [{pkg: 'registry+blddep', dep_kinds: [{kind: null}]}]},
        {id: 'registry+blddep', deps: []},
        {id: 'registry+dev', deps: [{pkg: 'registry+devnormal', dep_kinds: [{kind: null}]}]},
        {id: 'registry+devnormal', deps: []},
        {id: 'registry+shared', deps: [{pkg: 'registry+dev', dep_kinds: [{kind: 'dev'}]}]},
      ],
    },
  };
  const scopes = parseCargoScopes(metadata);
  assert.equal(scopes.get('root@0.1.0'), 'runtime');
  assert.equal(scopes.get('rt@1.0.0'), 'runtime');
  assert.equal(scopes.get('shared@1.0.0'), 'runtime');
  assert.equal(scopes.get('bld@1.0.0'), 'build');
  assert.equal(scopes.get('blddep@1.0.0'), 'build');
  assert.equal(scopes.get('dev@1.0.0'), 'test');
  assert.equal(scopes.get('devnormal@1.0.0'), 'test');
  assert.equal(scopes.get('rt'), 'runtime');
});

test('parses cargo audit vulnerabilities and warnings with classified scopes', () => {
  const report = {
    vulnerabilities: {
      found: true,
      count: 2,
      list: [
        {
          advisory: {
            id: 'RUSTSEC-2026-0001',
            package: 'rt',
            title: 'Runtime bug',
            cvss: 'CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H',
            aliases: ['CVE-2026-0001'],
            url: 'https://rustsec.org/advisories/RUSTSEC-2026-0001',
          },
          versions: {patched: ['1.0.1']},
          package: {name: 'rt', version: '1.0.0'},
        },
        {
          advisory: {
            id: 'RUSTSEC-2026-0002',
            package: 'dev',
            title: 'Dev bug',
            cvss: 'CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H',
          },
          versions: {patched: []},
          package: {name: 'dev', version: '1.0.0'},
        },
      ],
    },
    warnings: {
      unmaintained: [{kind: 'unmaintained', package: {name: 'bld', version: '1.0.0'}, advisory: {id: 'RUSTSEC-2026-0003', title: 'Build crate unmaintained'}}],
    },
  };
  const metadata = {
    packages: [
      {id: 'root', name: 'root', version: '0.1.0'},
      {id: 'rt', name: 'rt', version: '1.0.0'},
      {id: 'dev', name: 'dev', version: '1.0.0'},
      {id: 'bld', name: 'bld', version: '1.0.0'},
    ],
    workspace_members: ['root'],
    resolve: {nodes: [
      {id: 'root', deps: [
        {pkg: 'rt', dep_kinds: [{kind: null}]},
        {pkg: 'dev', dep_kinds: [{kind: 'dev'}]},
        {pkg: 'bld', dep_kinds: [{kind: 'build'}]},
      ]},
      {id: 'rt', deps: []},
      {id: 'dev', deps: []},
      {id: 'bld', deps: []},
    ]},
  };
  const findings = parseCargoAudit(JSON.stringify(report), metadata);
  assert.equal(findings.length, 3);
  const runtime = findings.find(item => item.id === 'RUSTSEC-2026-0001');
  assert.equal(runtime?.reachability, 'runtime');
  assert.equal(runtime?.severity, 'critical');
  assert.equal(runtime?.fixedVersion, '1.0.1');
  assert.deepEqual(runtime?.aliases, ['CVE-2026-0001']);
  assert.equal(findings.find(item => item.id === 'RUSTSEC-2026-0002')?.reachability, 'test');
  assert.equal(findings.find(item => item.id === 'RUSTSEC-2026-0003')?.reachability, 'build');
  const evaluation = evaluateFindings(findings, [], {today});
  assert.deepEqual(evaluation.failures.map(item => item.id), ['RUSTSEC-2026-0001']);
  assert.deepEqual(evaluation.warnings.map(item => item.id).sort(), ['RUSTSEC-2026-0002', 'RUSTSEC-2026-0003']);
  const withoutMetadata = parseCargoAudit(JSON.stringify(report));
  assert.equal(withoutMetadata.find(item => item.id === 'RUSTSEC-2026-0001')?.reachability, 'unknown');
  assert.throws(() => parseCargoAudit('{}'), /missing vulnerabilities/);
});

test('parses reachability-aware govulncheck streams and classifies runtime, test and module findings', () => {
  const osvRuntime = {
    id: 'GO-2026-0001',
    summary: 'Runtime bug',
    aliases: ['CVE-2026-1111'],
    database_specific: {url: 'https://pkg.go.dev/GO-2026-0001', severity: 'HIGH'},
    affected: [{package: {name: 'example.com/rt', ecosystem: 'Go'}}],
  };
  const osvTests = {
    id: 'GO-2026-0002',
    summary: 'Test bug',
    aliases: ['CVE-2026-2222'],
    affected: [{package: {name: 'example.com/dev', ecosystem: 'Go'}}],
  };
  const osvModule = {
    id: 'GO-2026-0003',
    summary: 'Module bug',
    affected: [{package: {name: 'example.com/mod', ecosystem: 'Go'}}],
  };
  const osvUnused = {id: 'GO-2026-0004', summary: 'Not installed', affected: [{package: {name: 'example.com/none'}}]};
  const config = {config: {protocol_version: 'v1.0.0', scanner_name: 'govulncheck', scan_level: 'symbol'}};
  const runtimeStream = ndjson([
    config,
    {osv: osvRuntime},
    {osv: osvTests},
    {osv: osvModule},
    {osv: osvUnused},
    {finding: {
      osv: 'GO-2026-0001',
      fixed_version: 'v1.0.1',
      trace: [{module: 'example.com/rt', version: 'v1.0.0', package: 'example.com/rt', function: 'Boom'}],
    }},
    {finding: {
      osv: 'GO-2026-0003',
      trace: [{module: 'example.com/mod', version: 'v1.0.0'}],
    }},
  ]);
  const testsStream = ndjson([
    config,
    {osv: osvRuntime},
    {osv: osvTests},
    {osv: osvModule},
    {finding: {
      osv: 'GO-2026-0002',
      trace: [
        {module: 'example.com/dev', version: 'v1.0.0', package: 'example.com/dev', function: 'Boom'},
        {module: 'example.com/dev', version: 'v1.0.0', package: 'example.com/dev', function: 'TestBoom', position: {filename: 'x_test.go', line: 1, column: 1}},
      ],
    }},
  ]);
  const findings = parseGovulncheck(runtimeStream, testsStream);
  assert.deepEqual(findings.map(item => item.id), ['GO-2026-0001', 'GO-2026-0002', 'GO-2026-0003']);
  const runtime = findings.find(item => item.id === 'GO-2026-0001');
  assert.equal(runtime?.reachability, 'runtime');
  assert.equal(runtime?.severity, 'high');
  assert.equal(runtime?.package, 'example.com/rt');
  assert.equal(runtime?.version, 'v1.0.0');
  assert.equal(runtime?.fixedVersion, 'v1.0.1');
  assert.deepEqual(runtime?.aliases, ['CVE-2026-1111']);
  assert.equal(findings.find(item => item.id === 'GO-2026-0002')?.reachability, 'test');
  assert.equal(findings.find(item => item.id === 'GO-2026-0003')?.reachability, 'module');
  const evaluation = evaluateFindings(findings, [], {today});
  assert.deepEqual(evaluation.failures.map(item => item.id), ['GO-2026-0001']);
  assert.equal(evaluation.warnings.length, 2);
  const kev = evaluateFindings(findings, [], {today, kev: new Set(['CVE-2026-1111'])});
  assert.equal(kev.failures[0].kev, true);
  assert.throws(() => parseGovulncheck(''), /empty/);
  assert.throws(() => parseGovulncheck('{"progress":{}}'), /config/);
});

test('distinguishes an imported Go package from a reachable affected symbol', () => {
  const config = {config: {scan_level: 'symbol'}};
  const frame = {module: 'example.org/m', package: 'example.org/m/p'};
  const imported = {finding: {osv: 'GO-2026-0005', trace: [frame]}};
  const called = {finding: {osv: 'GO-2026-0005', trace: [{...frame, function: 'Affected'}]}};
  const runtime = ndjson([config, imported]);
  const tests = ndjson([config, imported, called]);
  assert.equal(parseGovulncheck(runtime)[0].reachability, 'package');
  assert.equal(parseGovulncheck(runtime, tests)[0].reachability, 'test');
  assert.equal(parseGovulncheck(tests)[0].reachability, 'runtime');
  assert.throws(() => parseGovulncheck(ndjson([{config: {scan_level: 'package'}}, imported])), /symbol-level/);
});

test('parses govulncheck pretty-printed concatenated JSON messages', () => {
  const messages = [
    {config: {protocol_version: 'v1.0.0', scanner_name: 'govulncheck', scan_level: 'symbol'}},
    {osv: {id: 'GO-2026-0010', summary: 'Pretty stream bug', affected: [{package: {name: 'example.com/pretty'}}]}},
    {finding: {osv: 'GO-2026-0010', trace: [{module: 'example.com/pretty', version: 'v1.0.0', package: 'example.com/pretty', function: 'Boom'}]}},
  ];
  const pretty = messages.map(message => JSON.stringify(message, null, 2)).join('\n');
  const findings = parseGovulncheck(pretty);
  assert.equal(findings.length, 1);
  assert.equal(findings[0].id, 'GO-2026-0010');
  assert.equal(findings[0].reachability, 'runtime');
  assert.equal(findings[0].package, 'example.com/pretty');
  assert.throws(() => parseGovulncheck('not json'), /JSON message stream/);
  assert.throws(() => parseGovulncheck('{"config":{}'), /incomplete JSON/);
});

test('parses npm audit findings with runtime and development scopes', () => {
  const lockfile = {
    lockfileVersion: 3,
    packages: {
      '': {name: 'app'},
      'node_modules/a': {version: '1.2.3', dev: false},
      'node_modules/b': {version: '2.0.0', dev: true},
      'node_modules/c': {version: '3.0.0', dev: true},
    },
  };
  const report = {
    auditReportVersion: 2,
    vulnerabilities: {
      a: {
        name: 'a',
        severity: 'high',
        nodes: ['node_modules/a'],
        via: [{
          source: 123,
          name: 'a',
          title: 'A bad',
          url: 'https://github.com/advisories/GHSA-aaaa-bbbb-cccc',
          severity: 'high',
        }],
      },
      b: {
        name: 'b',
        severity: 'moderate',
        nodes: ['node_modules/b'],
        via: [{source: 456, name: 'b', title: 'B bad', severity: 'moderate'}],
      },
      c: {
        name: 'c',
        severity: 'low',
        nodes: ['node_modules/c'],
        via: ['a'],
      },
    },
    metadata: {vulnerabilities: {}},
  };
  const findings = parseNpmAudit(JSON.stringify(report), 'desktop/package-lock.json', lockfile);
  assert.equal(findings.length, 3);
  const runtime = findings.find(item => item.package === 'a');
  assert.equal(runtime?.id, 'GHSA-AAAA-BBBB-CCCC');
  assert.equal(runtime?.reachability, 'runtime');
  assert.equal(runtime?.version, '1.2.3');
  assert.equal(runtime?.location, 'desktop/package-lock.json#a');
  assert.equal(findings.find(item => item.package === 'b')?.severity, 'medium');
  assert.equal(findings.find(item => item.package === 'b')?.reachability, 'development');
  assert.equal(findings.find(item => item.package === 'c')?.id, 'npm:c');
  assert.match(findings.find(item => item.package === 'c')?.title ?? '', /vulnerable through a/);
  const evaluation = evaluateFindings(findings, [], {today});
  assert.deepEqual(evaluation.failures.map(item => item.package), ['a']);
  assert.throws(() => parseNpmAudit(JSON.stringify({error: {summary: 'registry unavailable'}}), 'package-lock.json', lockfile), /npm audit failed/);
  assert.throws(() => parseNpmAudit('{}', 'package-lock.json', lockfile), /missing vulnerabilities/);
});

test('treats the packaged Electron runtime as runtime even though it is a devDependency', () => {
  const lockfile = {lockfileVersion: 3, packages: {'': {name: 'app'}, 'node_modules/electron': {version: '40.0.0', dev: true}}};
  const report = {
    auditReportVersion: 2,
    vulnerabilities: {
      electron: {
        name: 'electron', severity: 'high', nodes: ['node_modules/electron'],
        via: [{source: 789, name: 'electron', title: 'Sandbox bypass', url: 'https://github.com/advisories/GHSA-eeee-ffff-gggg', severity: 'high'}],
      },
    },
  };
  const findings = parseNpmAudit(JSON.stringify(report), 'desktop/package-lock.json', lockfile);
  assert.equal(findings[0]?.reachability, 'runtime');
  assert.deepEqual(evaluateFindings(findings, [], {today}).failures.map(item => item.package), ['electron']);
});

test('discovers all npm lockfiles outside ignored directories', t => {
  const root = mkdtempSync(join(tmpdir(), 'omgui-lockfiles-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  for (const directory of ['desktop', 'apps/x', 'node_modules/pkg', '.git']) {
    mkdirSync(join(root, directory), {recursive: true});
  }
  writeFileSync(join(root, 'desktop/package-lock.json'), '{}');
  writeFileSync(join(root, 'apps/x/package-lock.json'), '{}');
  writeFileSync(join(root, 'apps/x/npm-shrinkwrap.json'), '{}');
  writeFileSync(join(root, 'node_modules/pkg/package-lock.json'), '{}');
  writeFileSync(join(root, '.git/package-lock.json'), '{}');
  writeFileSync(join(root, 'pnpm-lock.yaml'), '');
  assert.deepEqual(discoverNpmLockfiles(root), [
    'apps/x/npm-shrinkwrap.json',
    'apps/x/package-lock.json',
    'desktop/package-lock.json',
  ]);
});
