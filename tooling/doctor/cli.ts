import {fileURLToPath} from 'node:url';
import {parseArgs} from 'node:util';
import {doctor} from './index.ts';

export const usage = 'doctor [--fix] [--json] — check or provision pinned tools, desktop dependencies and Electron runtime';

export function diagnose(root: string, fix = false) {
  const report = doctor(root, {fix});
  if (!report.ok) process.exitCode = 1;
  return report;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  try {
    const {values} = parseArgs({options: {fix: {type: 'boolean'}, json: {type: 'boolean'}, help: {type: 'boolean', short: 'h'}}});
    const result = values.help ? {command: 'doctor', usage} : diagnose(fileURLToPath(new URL('../../', import.meta.url)), values.fix);
    console.log(values.help && !values.json ? usage : JSON.stringify(result, null, 2));
  } catch (error) {
    console.error(JSON.stringify({error: (error as Error).message}));
    process.exitCode = 1;
  }
}
