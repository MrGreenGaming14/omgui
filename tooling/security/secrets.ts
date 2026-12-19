import {execFileSync} from 'node:child_process';
import {readFileSync, statSync} from 'node:fs';
import {join, posix} from 'node:path';
import type {Finding, Severity} from './policy.ts';

interface SecretRule {
  id: string;
  description: string;
  severity: Severity;
  pattern: RegExp;
}

const rules: SecretRule[] = [
  {
    id: 'github-token',
    description: 'GitHub token pattern',
    severity: 'critical',
    pattern: /\b(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{82,})\b/,
  },
  {
    id: 'aws-access-key',
    description: 'AWS access key id pattern',
    severity: 'critical',
    pattern: /\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/,
  },
  {
    id: 'private-key',
    description: 'Private key block header',
    severity: 'critical',
    pattern: /-----BEGIN (?:RSA |EC |OPENSSH |DSA |PGP )?PRIVATE KEY-----/,
  },
  {
    id: 'slack-token',
    description: 'Slack token pattern',
    severity: 'high',
    pattern: /\bxox[baprs]-[A-Za-z0-9-]{10,}\b/,
  },
  {
    id: 'npm-token',
    description: 'npm access token pattern',
    severity: 'high',
    pattern: /\bnpm_[A-Za-z0-9]{36}\b/,
  },
  {
    id: 'stripe-live-key',
    description: 'Stripe live secret key pattern',
    severity: 'critical',
    pattern: /\bsk_live_[A-Za-z0-9]{20,}\b/,
  },
  {
    id: 'google-api-key',
    description: 'Google API key pattern',
    severity: 'high',
    pattern: /\bAIza[0-9A-Za-z_-]{35}\b/,
  },
];

function isSensitiveFile(path: string) {
  const name = posix.basename(path.replaceAll('\\', '/'));
  if (/^\.env(?:\.(?!example$|sample$|template$|dist$)[^/]+)?$/i.test(name)) return true;
  if (/^id_(?:rsa|dsa|ecdsa|ed25519)$/i.test(name)) return true;
  return /\.(?:pem|key|p12|pfx|jks|keystore)$/i.test(name);
}

export function scanText(text: string, path: string): Finding[] {
  const findings: Finding[] = [];
  const lines = text.split(/\r?\n/);
  lines.forEach((line, index) => {
    for (const rule of rules) {
      if (!rule.pattern.test(line)) continue;
      findings.push({
        ecosystem: 'secret',
        id: rule.id,
        title: rule.description,
        severity: rule.severity,
        reachability: 'unknown',
        location: `${path}:${index + 1}`,
      });
    }
  });
  return findings;
}

export function scanFile(path: string, text: string): Finding[] {
  const findings = scanText(text, path);
  if (isSensitiveFile(path)) {
    findings.unshift({
      ecosystem: 'secret',
      id: 'sensitive-file',
      title: 'Credential or private key file must not be tracked',
      severity: 'high',
      reachability: 'unknown',
      location: path,
    });
  }
  return findings;
}

export function scanFiles(root: string, paths: string[]): Finding[] {
  const findings: Finding[] = [];
  for (const path of paths) {
    const absolute = join(root, path);
    const info = statSync(absolute, {throwIfNoEntry: false});
    if (!info?.isFile() || info.size > 5 * 1024 * 1024) continue;
    const buffer = readFileSync(absolute);
    if (buffer.includes(0)) continue;
    findings.push(...scanFile(path.replaceAll('\\', '/'), buffer.toString('utf8')));
  }
  return findings;
}

function repositoryPaths(root: string) {
  const output = execFileSync('git', ['ls-files', '-z', '--cached', '--others', '--exclude-standard'], {
    cwd: root,
    encoding: 'utf8',
    maxBuffer: 100 * 1024 * 1024,
  });
  return output.split('\0').filter(Boolean);
}

export function scanRepository(root: string): Finding[] {
  return scanFiles(root, repositoryPaths(root));
}
