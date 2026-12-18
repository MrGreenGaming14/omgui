import {spawnSync} from 'node:child_process';
import {realpathSync} from 'node:fs';
import {createRequire} from 'node:module';
import {resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

export const RETRY_DELAYS_MS = [2_000, 5_000, 10_000];

const TRANSIENT = /(?:fetch failed|Response code (?:408|429|5\d\d)\b|ECONNRESET|ECONNREFUSED|ETIMEDOUT|EAI_AGAIN|ENOTFOUND|EPIPE|socket hang up|UND_ERR_[A-Z_]+)/i;
const INTEGRITY = /did not match expected checksum|checksum mismatch/i;

export function isTransientDownloadFailure(output) {
  if (INTEGRITY.test(output)) return false;
  return TRANSIENT.test(output);
}

function wait(milliseconds) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, milliseconds);
}

function invoke(script, desktop) {
  return spawnSync(process.execPath, [script], {
    cwd: desktop,
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024,
  });
}

function report(stdout, stderr) {
  if (stdout) process.stdout.write(stdout);
  if (stderr) process.stderr.write(stderr);
}

export function installElectron({script, delays = RETRY_DELAYS_MS, run, sleep = wait, report: forward = report}) {
  const attempts = delays.length + 1;
  let status = null;
  for (let attempt = 1; attempt <= attempts; attempt += 1) {
    const result = run(script);
    if (result.error) throw result.error;
    forward(result.stdout ?? '', result.stderr ?? '');
    status = result.status;
    if (status === 0) return {ok: true, attempts: attempt};
    const output = `${result.stdout ?? ''}\n${result.stderr ?? ''}`;
    if (attempt === attempts || !isTransientDownloadFailure(output)) {
      return {ok: false, attempts: attempt, status};
    }
    const delay = delays[attempt - 1];
    forward('', `install-electron: transient download failure (attempt ${attempt}/${attempts}); retrying in ${delay}ms\n`);
    sleep(delay);
  }
  return {ok: false, attempts, status};
}

function defaultScript() {
  const require = createRequire(new URL('../package.json', import.meta.url));
  return require.resolve('electron/install.js');
}

function main() {
  const desktop = fileURLToPath(new URL('../', import.meta.url));
  const script = defaultScript();
  const result = installElectron({script, run: candidate => invoke(candidate, desktop)});
  if (!result.ok) {
    process.stderr.write(`install-electron: failed after ${result.attempts} attempt(s) with exit code ${result.status}\n`);
    process.exitCode = 1;
  }
}

if (process.argv[1] && realpathSync(resolve(process.argv[1])) === realpathSync(fileURLToPath(import.meta.url))) {
  main();
}
