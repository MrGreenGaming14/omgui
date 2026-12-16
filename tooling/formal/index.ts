import {spawnSync} from 'node:child_process';
import {mkdtempSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {toolchains} from '../doctor/index.ts';
import {readPins} from '../doctor/install.ts';

export function formal(root: string) {
  const tools = toolchains(readPins(root), ['lean', 'java', 'tla'], false);
  for (const tool of tools) if (!tool.ok) throw new Error(`${tool.name}: ${tool.problem}`);
  const [lean, java, tla] = tools;
  const run = (id: string, command: string, args: string[], success?: string) => {
    const result = spawnSync(command, args, {cwd: root, encoding: 'utf8'});
    if (result.error) throw result.error;
    const output = result.stdout + result.stderr;
    const passed = result.status === 0 && (!success || output.includes(success));
    return {id, status: passed ? 'passed' : 'failed', output: success || !passed ? output : undefined};
  };
  const dir = mkdtempSync(join(tmpdir(), 'omgui-tlc-'));
  try {
    const results = [
      run('formal.grants-lean', lean.path, ['formal/Grants.lean']),
      run('formal.grants-tla', java.path, ['-cp', tla.path, 'tlc2.TLC', '-workers', '2', '-metadir', dir,
        '-noGenerateSpecTE', '-config', 'formal/Grants.cfg', 'formal/Grants.tla'], 'No error has been found'),
    ];
    return {ok: results.every(result => result.status === 'passed'), results};
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
}
