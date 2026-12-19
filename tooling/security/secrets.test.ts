import assert from 'node:assert/strict';
import {mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {scanFile, scanFiles, scanText} from './secrets.ts';

function synthetic(parts: string[], separator = '') {
  return parts.join(separator);
}

test('detects credential patterns without echoing matched values', () => {
  const github = synthetic(['gh', 'p_', 'A'.repeat(36)]);
  const aws = synthetic(['AK', 'IA', 'ABCDEFGHIJKLMNOP']);
  const npm = synthetic(['np', 'm_', 'A'.repeat(36)]);
  const slack = synthetic(['xo', 'xb-', '1234567890abcdef']);
  const stripe = synthetic(['sk_', 'live_', 'A'.repeat(24)]);
  const google = synthetic(['AI', 'za', 'A'.repeat(35)]);
  const privateKey = synthetic(['-----BEGIN ', 'RSA PRIVATE KEY-----']);
  const cases = [
    [github, 'github-token'],
    [aws, 'aws-access-key'],
    [npm, 'npm-token'],
    [slack, 'slack-token'],
    [stripe, 'stripe-live-key'],
    [google, 'google-api-key'],
    [privateKey, 'private-key'],
  ];
  for (const [secret, id] of cases) {
    const findings = scanText(`header\nvalue = "${secret}"\n`, 'config/settings.ts');
    assert.equal(findings.length, 1, `expected ${id}`);
    assert.equal(findings[0].id, id);
    assert.equal(findings[0].location, 'config/settings.ts:2');
    assert.ok(!JSON.stringify(findings).includes(secret), `${id} must be redacted`);
  }
});

test('accepts safe placeholders, public keys and environment references', () => {
  const safe = [
    'ghp_placeholder',
    'AKIA12345678',
    'npm_' + 'x'.repeat(20),
    'sk_live_test',
    '-----BEGIN PUBLIC KEY-----',
    'const token = process.env.GITHUB_TOKEN;',
    'token: ${{ secrets.GITHUB_TOKEN }}',
    'sha512-abcdefghijklmnopqrstuvwxyz0123456789',
  ].join('\n');
  assert.deepEqual(scanText(safe, 'safe.txt'), []);
});

test('flags tracked credential filenames but allows examples and public keys', () => {
  assert.equal(scanFile('.env', '').some(item => item.id === 'sensitive-file'), true);
  assert.equal(scanFile('config/.env.local', '').some(item => item.id === 'sensitive-file'), true);
  assert.equal(scanFile('keys/id_rsa', '').some(item => item.id === 'sensitive-file'), true);
  assert.equal(scanFile('keys/server.pem', '').some(item => item.id === 'sensitive-file'), true);
  assert.equal(scanFile('.env.example', '').length, 0);
  assert.equal(scanFile('.env.sample', '').length, 0);
  assert.equal(scanFile('keys/id_rsa.pub', '').length, 0);
  assert.equal(scanFile('docs/certificate.txt', '').length, 0);
});

test('scans text files and skips binary content', t => {
  const root = mkdtempSync(join(tmpdir(), 'omgui-secrets-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  const token = synthetic(['gh', 'p_', 'B'.repeat(36)]);
  writeFileSync(join(root, 'clean.txt'), 'no credentials here\n');
  writeFileSync(join(root, 'leak.txt'), `value=${token}\n`);
  writeFileSync(join(root, 'binary.dat'), Buffer.from([0, ...Buffer.from(token)]));
  writeFileSync(join(root, '.env.example'), 'EXAMPLE=1\n');
  const findings = scanFiles(root, ['clean.txt', 'leak.txt', 'binary.dat', '.env.example']);
  assert.deepEqual(findings.map(item => [item.id, item.location]), [['github-token', 'leak.txt:1']]);
});
