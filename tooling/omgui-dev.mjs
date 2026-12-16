import {spawn} from 'node:child_process';
import {createRequire} from 'node:module';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const require = createRequire(join(root, 'desktop/package.json'));
const args = process.argv[2] === 'doctor'
  ? ['--experimental-strip-types', join(root, 'tooling/doctor/cli.ts'), ...process.argv.slice(3)]
  : [require.resolve('tsx/cli'), '--tsconfig', join(root, 'tooling/tsconfig.json'),
    join(root, 'tooling/cli/index.ts'), ...process.argv.slice(2)];
const child = spawn(process.execPath, args, {stdio: 'inherit'});

const groupSignals = new Set(['SIGINT', 'SIGHUP']);
const forward = signal => {
  if (process.platform === 'win32' || (groupSignals.has(signal) && process.stdin.isTTY)) return;
  child.kill(signal);
};
const signals = ['SIGINT', 'SIGTERM', 'SIGHUP'];
for (const signal of signals) process.on(signal, forward);
child.once('exit', (code, signal) => {
  for (const name of signals) process.off(name, forward);
  if (signal) process.kill(process.pid, signal);
  else process.exitCode = code;
});
