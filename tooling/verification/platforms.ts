import {readFileSync} from 'node:fs';
import {parse} from 'yaml';

export const python = process.platform === 'win32' ? 'python' : 'python3';

export const runners: Record<string, string> = JSON.parse(process.env.CI_RUNNERS ??
  parse(readFileSync(new URL('../../.github/workflows/ci.yml', import.meta.url), 'utf8')).env.CI_RUNNERS);
export const platforms = Object.entries(runners).map(([platform, os]) => ({
  platform, os, node: platform === 'windows' ? 'win32' : platform === 'macos' ? 'darwin' : platform,
  go: platform === 'macos' ? 'darwin' : platform,
}));
