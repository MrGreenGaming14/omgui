import {copyFile} from 'node:fs/promises';
import {fileURLToPath} from 'node:url';
import {build} from 'esbuild';
import {buildHost} from './build-host.mjs';

const desktop = new URL('./', import.meta.url);
const common = {
  absWorkingDir: fileURLToPath(desktop),
  bundle: true,
  target: 'es2022',
  define: {'process.env.NODE_ENV': '"production"'},
};

await Promise.all([
  buildHost('dist'),
  build({
    ...common,
    entryPoints: {index: 'renderer/index.tsx'},
    outdir: 'dist/renderer',
    platform: 'browser',
    format: 'iife',
    jsx: 'automatic',
    assetNames: 'assets/[name]-[hash]',
    loader: {'.woff2': 'file', '.woff': 'file', '.ttf': 'file'},
    minify: true,
  }),
]);

await copyFile(new URL('renderer/index.html', desktop), new URL('dist/renderer/index.html', desktop));
await copyFile(new URL('node_modules/@fontsource/jetbrains-mono/LICENSE', desktop),
  new URL('dist/renderer/assets/JetBrains-Mono-LICENSE.txt', desktop));
await copyFile(new URL('node_modules/@fontsource/noto-color-emoji/LICENSE', desktop),
  new URL('dist/renderer/assets/Noto-Color-Emoji-LICENSE.txt', desktop));
await copyFile(new URL('renderer/LICENSE-LobeHub', desktop), new URL('dist/renderer/assets/LobeHub-LICENSE.txt', desktop));
await copyFile(new URL('node_modules/temml/LICENSE', desktop), new URL('dist/renderer/assets/Temml-LICENSE.txt', desktop));
