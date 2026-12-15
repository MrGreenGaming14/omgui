import {mkdir, readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {appData, shellQuote} from '../../../../tooling/driver/isolation.mjs';
import {ready, tileUI} from '../../../../tooling/driver/ui.mjs';
import {exerciseInterop} from './interop.mjs';

export async function verify({fixture, open, env, root}) {
  const runner = fileURLToPath(new URL('./interop.mjs', import.meta.url));
  const data = appData(env);
  await Promise.all([mkdir(data), mkdir(join(root, 'omp-agent'))]);
  await writeFile(join(data, 'config.toml'), 'version = 1\n[harness]\ndefault = "claude-code"\n[network.discovery]\nmdns = false\ntailscale = false\n');
  for (const harness of ['claude', 'omp']) {
    await writeFile(join(env.PATH, harness),
      `#!/bin/sh\nexec ${shellQuote(process.execPath)} ${shellQuote(runner)} ${harness} "$@"\n`, {mode: 0o700});
  }
  await fixture();
  try {
    await open({timeout: 25_000});
  } catch (error) {
    const events = await readFile(join(root, 'interop-events'), 'utf8').catch(cause => {
      if (cause.code !== 'ENOENT') throw cause;
      return '';
    });
    if (events) console.error(`Interop fixture events:\n${events.trimEnd()}`);
    throw error;
  }
}

export async function run({window, root, electron: {dialog}}) {
  dialog.showOpenDialog = async () => ({canceled: false, filePaths: [join(root, 'orchard')]});
  await ready(window);
  return exerciseInterop(window, tileUI, dialog);
}
