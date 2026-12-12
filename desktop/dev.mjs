import {spawn} from 'node:child_process';
import {randomBytes} from 'node:crypto';
import {once} from 'node:events';
import {mkdtemp, rm} from 'node:fs/promises';
import {join} from 'node:path';
import react from '@vitejs/plugin-react';
import electron from 'electron';
import {createServer} from 'vite';
import {buildHost} from './build-host.mjs';

const desktop = import.meta.dirname;
const nonce = randomBytes(24).toString('base64');
const server = await createServer({
  root: join(desktop, 'renderer'),
  configFile: false,
  publicDir: false,
  appType: 'mpa',
  plugins: [react()],
  html: {cspNonce: nonce},
  optimizeDeps: {entries: ['dev.html']},
  server: {
    host: '127.0.0.1', port: 0, cors: false,
    fs: {allow: ['renderer', 'shared', 'node_modules'].map(dir => join(desktop, dir))},
    headers: {
      'Content-Security-Policy': `default-src 'none'; script-src 'self' 'nonce-${nonce}'; style-src 'self' 'nonce-${nonce}'; font-src 'self' data:; img-src data:; connect-src 'self' ws://127.0.0.1:*; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`,
    },
  },
});

// Keep development entry points out of dist, including when a build runs concurrently.
const outdir = await mkdtemp(join(desktop, '.dev-'));
try {
  await server.listen();
  const origin = new URL(server.resolvedUrls.local[0]).origin;
  await buildHost(outdir, origin);
  const child = spawn(electron, [join(outdir, 'main.cjs')], {stdio: 'inherit'});
  for (const signal of ['SIGINT', 'SIGTERM']) process.once(signal, () => child.kill(signal));
  const [code, signal] = await once(child, 'exit');
  process.exitCode = code ?? (signal === 'SIGINT' ? 130 : 1);
} finally {
  await server.close();
  await rm(outdir, {recursive: true, force: true});
}
