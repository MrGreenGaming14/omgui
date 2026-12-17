import {appendFileSync} from 'node:fs';
import {delimiter, dirname} from 'node:path';
import {fileURLToPath} from 'node:url';
import {toolchains} from './index.ts';
import {archives, readPins, type Key} from './install.ts';

const keys: Key[] = [];
if (process.argv[2] === 'formal') keys.push('lean', 'java', 'tla');
if (process.argv[2] === 'actionlint') keys.push('actionlint', 'shellcheck', 'pyflakes');
if (process.env.SMOKE === 'true') keys.push('xvfb', 'xauth');
if (process.env.OMGUI_OBSERVE_FILES && process.env.OMGUI_OBSERVE_FILES !== '[]') keys.push('strace');
const versions = readPins(fileURLToPath(new URL('../../', import.meta.url)));
const inherited = (process.env.PATH ?? '').split(delimiter);
for (const tool of toolchains(versions, keys, true)) {
  if (!tool.ok) throw new Error(`${tool.name}: ${tool.problem}`);
  if (archives[tool.name as Key].file) continue;
  const bin = dirname(tool.path);
  if (!inherited.includes(bin)) appendFileSync(process.env.GITHUB_PATH!, `${bin}\n`);
}
