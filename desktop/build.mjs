import {copyFile, mkdir} from 'node:fs/promises';
import {fileURLToPath} from 'node:url';
import {build} from 'esbuild';

const desktop = new URL('./', import.meta.url);
const common = {
  absWorkingDir: fileURLToPath(desktop),
  bundle: true,
  target: 'es2022',
  define: {'process.env.NODE_ENV': '"production"'},
};
const browser = {
  ...common,
  platform: 'browser',
  format: 'iife',
  jsx: 'automatic',
  assetNames: 'assets/[name]-[hash]',
  loader: {'.woff2': 'file', '.woff': 'file', '.ttf': 'file'},
  minify: true,
};

await Promise.all([
  build({
    ...common,
    entryPoints: {main: 'host/main.ts', preload: 'host/preload.ts'},
    outdir: 'dist',
    outExtension: {'.js': '.cjs'},
    platform: 'node',
    format: 'cjs',
    external: ['electron', '*.node'],
  }),
  build({...browser, entryPoints: {index: 'renderer/bootstrap.tsx', 'composerGlow.worker': 'renderer/composerGlow.worker.ts'}, outdir: 'dist/renderer'}),
  build({
    ...browser,
    define: {...common.define, 'process.platform': '"win32"'},
    entryPoints: {index: 'renderer/web/main.tsx', 'composerGlow.worker': 'renderer/composerGlow.worker.ts'},
    outdir: 'dist/web',
  }),
]);

const licenses = [
  ['node_modules/@fontsource/jetbrains-mono/LICENSE', 'JetBrains-Mono-LICENSE.txt'],
  ['node_modules/@fontsource/noto-color-emoji/LICENSE', 'Noto-Color-Emoji-LICENSE.txt'],
  ['renderer/LICENSE-LobeHub', 'LobeHub-LICENSE.txt'],
  ['node_modules/temml/LICENSE', 'Temml-LICENSE.txt'],
];
for (const out of ['dist/renderer', 'dist/web']) {
  for (const [from, to] of licenses) await copyFile(new URL(from, desktop), new URL(`${out}/assets/${to}`, desktop));
}
await copyFile(new URL('renderer/index.html', desktop), new URL('dist/renderer/index.html', desktop));
await copyFile(new URL('renderer/web/index.html', desktop), new URL('dist/web/index.html', desktop));
await copyFile(new URL('renderer/web/manifest.webmanifest', desktop), new URL('dist/web/manifest.webmanifest', desktop));
for (const size of [192, 512]) {
  await copyFile(new URL(`assets/web-${size}.png`, desktop), new URL(`dist/web/icon-${size}.png`, desktop));
}
await mkdir(new URL('dist/assets', desktop), {recursive: true});
await copyFile(new URL('assets/omp.ico', desktop), new URL('dist/assets/omp.ico', desktop));
await copyFile(new URL('assets/tray.png', desktop), new URL('dist/assets/tray.png', desktop));
