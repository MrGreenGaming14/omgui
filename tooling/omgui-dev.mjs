import {spawn} from 'node:child_process';
import {createRequire} from 'node:module';
import {join} from 'node:path';
import {fileURLToPath, pathToFileURL} from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const require = createRequire(join(root, 'desktop/package.json'));
const doctor = process.argv[2] === 'doctor';
const args = doctor
  ? ['--experimental-strip-types', join(root, 'tooling/doctor/cli.ts'), ...process.argv.slice(3)]
  : ['--import', pathToFileURL(require.resolve('tsx')).href, join(root, 'tooling/cli/index.ts'), ...process.argv.slice(2)];
const env = doctor ? process.env : {...process.env, TSX_TSCONFIG_PATH: join(root, 'tooling/tsconfig.json')};
const child = spawn(process.execPath, args, {stdio: 'inherit', env});

const forward = signal => {
  if (process.platform !== 'win32') child.kill(signal);
};
const signals = ['SIGINT', 'SIGTERM', 'SIGHUP'];
for (const signal of signals) process.on(signal, forward);
child.once('exit', (code, signal) => {
  for (const name of signals) process.off(name, forward);
  if (signal) process.kill(process.pid, signal);
  else process.exitCode = code;
});
