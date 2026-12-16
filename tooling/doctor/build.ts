import {createHash} from 'node:crypto';
import {existsSync, globSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync} from 'node:fs';
import {dirname, join, relative} from 'node:path';

const sources = {
  bundle: ['desktop/{app,assets,build,features,ui}/**/*', 'desktop/tsconfig*.json'],
  addon: ['Cargo.toml', 'Cargo.lock', '.cargo/**', 'rust-toolchain*', 'crates/**/*', 'desktop/addon/**/*', 'netd/**/*'],
};
type Build = keyof typeof sources;

export function buildInputs(root: string, name: Build, version: string) {
  const hash = createHash('sha256').update(JSON.stringify([name, version, process.platform, process.arch]));
  const paths = globSync([...sources[name], 'desktop/package*.json'], {cwd: root, withFileTypes: true})
    .filter(entry => entry.isFile() || entry.isSymbolicLink()).map(entry => {
      const path = join(entry.parentPath, entry.name);
      if (entry.isSymbolicLink() && !statSync(path, {throwIfNoEntry: false})?.isFile()) {
        throw new Error(`Build input symlink must point to a regular file: ${relative(root, path)}`);
      }
      return path;
    });
  for (const path of paths.sort()) {
    const bytes = readFileSync(path);
    hash.update(`\0${relative(root, path)}\0${bytes.length}\0`).update(bytes);
  }
  return hash.digest('hex');
}

export function buildOutputs(desktop: string, name: Build, platform = process.platform) {
  if (name === 'addon') return ['native/omgui_app.node', platform === 'win32' ? 'native/omgui-bridge.exe' : 'native/omgui-bridge',
    ...platform === 'darwin' ? ['native/omgui-files'] : []];
  const paths = new Set(['dist/main.cjs', 'dist/preload.cjs', 'dist/renderer/index.html', 'dist/renderer/index.js']);
  for (const entry of globSync('dist/**/*', {cwd: desktop, withFileTypes: true})) {
    if (entry.isFile()) paths.add(relative(desktop, join(entry.parentPath, entry.name)).replaceAll('\\', '/'));
  }
  return [...paths].sort();
}

export function ensureBuild(root: string, name: Build, version: string, input: string, build?: () => void) {
  const desktop = join(root, 'desktop');
  const stamp = join(desktop, 'node_modules/.cache/omgui-dev', name);
  function state() {
    const hash = createHash('sha256').update(input);
    for (const file of buildOutputs(desktop, name)) {
      const stat = statSync(join(desktop, file), {bigint: true, throwIfNoEntry: false});
      if (!stat?.isFile()) return;
      hash.update(`\0${file}\0${stat.size}:${stat.mtimeNs}:${stat.ino}`);
    }
    return hash.digest('hex');
  }
  if (existsSync(stamp) && readFileSync(stamp, 'utf8') === state()) return;
  if (!build) throw new Error(`Missing or stale ${name}; run node tooling/omgui-dev.mjs doctor --fix`);
  rmSync(stamp, {force: true});
  build();
  const next = state();
  if (!next) throw new Error(`Incomplete ${name} outputs`);
  if (buildInputs(root, name, version) !== input) throw new Error(`${name} sources changed during the build`);
  mkdirSync(dirname(stamp), {recursive: true});
  writeFileSync(stamp, next);
}
