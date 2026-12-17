import {mkdir, writeFile, symlink} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {desktop, shellQuote} from '../../../../tooling/driver/isolation.mjs';
import {ready, tileUI} from '../../../../tooling/driver/ui.mjs';
import {exerciseFullOutput} from './full-output.mjs';

export function before({nativeTheme}) {
  nativeTheme.themeSource = process.argv.includes('--dark') ? 'dark' : 'light';
}

export async function verify({fixture, open, env, root}) {
  const realOmp = process.env.OMGUI_SMOKE_OMP;
  if (realOmp) {
    env.OMGUI_SMOKE_REAL_OMP = '1';
    env.PI_CODING_AGENT_DIR = join(root, 'omp-agent');
    await Promise.all([
      mkdir(join(root, 'omp-sessions'), {mode: 0o700}),
      mkdir(env.PI_CODING_AGENT_DIR, {mode: 0o700}),
      symlink('/bin/bash', join(env.PATH, 'bash')),
      symlink('/usr/bin/seq', join(env.PATH, 'seq')),
    ]);
    const command = `#!/bin/sh\ncase " $* " in
    *" --mode rpc-ui "*|*" --mode rpc "*) set -- "$@" --no-extensions --no-title --no-lsp --no-judge --no-spotlight --no-rules --no-context-files --approval-mode yolo --session-dir ${shellQuote(join(root, 'omp-sessions'))} --extension ${shellQuote(join(desktop, 'features', 'full-output', 'verify', 'full-output-provider.ts'))} --model shell-replay/proof ;;
  esac
  exec ${shellQuote(resolve(realOmp))} "$@"\n`;
    await writeFile(join(env.PATH, 'omp'), command, {mode: 0o700});
  } else {
    await fixture('omp', new URL('./full-output.mjs', import.meta.url));
  }
  await open();
}

export async function run({window, root, electron: {clipboard, dialog}}) {
  dialog.showOpenDialog = async () => ({canceled: false, filePaths: [join(root, 'orchard')]});
  await ready(window);
  return exerciseFullOutput(window, clipboard, tileUI);
}
