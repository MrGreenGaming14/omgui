import {readFileSync} from 'node:fs';
import {parse} from 'yaml';

const workflow = parse(readFileSync(new URL('../../.github/workflows/ci.yml', import.meta.url), 'utf8'));
const runners: Record<string, string> = JSON.parse(workflow.env.CI_RUNNERS);
export const platforms = Object.entries(runners).map(([platform, os]) => ({
  platform, os, node: platform === 'windows' ? 'win32' : platform === 'macos' ? 'darwin' : platform,
  go: platform === 'macos' ? 'darwin' : platform,
}));
export const {linux} = runners;
