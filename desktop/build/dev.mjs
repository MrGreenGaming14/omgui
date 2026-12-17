import {randomBytes} from 'node:crypto';
import {join} from 'node:path';
import react from '@vitejs/plugin-react';
import {createServer} from 'vite';

const desktop = join(import.meta.dirname, '..');
const nonce = randomBytes(24).toString('base64');
const server = await createServer({
  root: desktop,
  configFile: false,
  publicDir: false,
  appType: 'mpa',
  plugins: [react()],
  html: {cspNonce: nonce},
  optimizeDeps: {entries: ['app/renderer/dev.html']},
  server: {
    host: '127.0.0.1', port: 0, cors: false,
    fs: {allow: ['app', 'features', 'ui', 'node_modules'].map(dir => join(desktop, dir))},
    headers: {
      'Content-Security-Policy': `default-src 'none'; script-src 'self' 'nonce-${nonce}'; style-src 'self' 'nonce-${nonce}'; font-src 'self' data:; img-src data:; connect-src 'self' ws://127.0.0.1:*; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`,
    },
  },
});

await server.listen();
process.parentPort.postMessage(server.httpServer.address().port);
