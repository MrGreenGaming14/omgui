import {copyFile, mkdir} from 'node:fs/promises';
import {resolve} from 'node:path';
import {build} from 'esbuild';

export async function buildHost(outdir, devOrigin = null) {
  await build({
    absWorkingDir: import.meta.dirname,
    bundle: true,
    target: 'es2022',
    define: {
      'process.env.NODE_ENV': JSON.stringify(devOrigin ? 'development' : 'production'),
      'process.env.OMGUI_DEV_ORIGIN': JSON.stringify(devOrigin),
    },
    entryPoints: {main: 'host/main.ts', preload: 'host/preload.ts'},
    outdir,
    outExtension: {'.js': '.cjs'},
    platform: 'node',
    format: 'cjs',
    external: ['electron', '*.node'],
  });
  const assets = resolve(import.meta.dirname, outdir, 'assets');
  await mkdir(assets, {recursive: true});
  await copyFile(new URL('assets/omp.ico', import.meta.url), resolve(assets, 'omp.ico'));
}
