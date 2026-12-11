import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {copyFile, realpath, rename, rm} from 'node:fs/promises';
import {randomUUID} from 'node:crypto';
import {extname} from 'node:path';
import {createInterface} from 'node:readline';

const workspace = new URL('../../', import.meta.url);
const packageName = 'omgui-app-node';
const manifest = await realpath(new URL(`crates/${packageName}/Cargo.toml`, workspace));
const output = new URL('./omgui_app.node', import.meta.url);

async function addonArtifact(stdout) {
  let artifact;
  for await (const line of createInterface({input: stdout, crlfDelay: Infinity})) {
    if (!line.startsWith('{')) {
      console.log(line);
      continue;
    }
    const message = JSON.parse(line);
    if (message.reason !== 'compiler-artifact' || !message.target.crate_types.includes('cdylib')) continue;
    if (await realpath(message.manifest_path) !== manifest) continue;
    for (const filename of message.filenames) {
      if (!['.dll', '.dylib', '.so'].includes(extname(filename))) continue;
      if (artifact && artifact !== filename) throw new Error(`Cargo reported multiple ${packageName} libraries; build for one target`);
      artifact = filename;
    }
  }
  return artifact;
}

// Local desktop builds should use the same optimized profile as shipped builds.
// CI can still request its fast compile explicitly with --profile ci.
const args = process.argv.slice(2);
const profile = args.includes('--release') || args.some(arg => arg === '--profile' || arg.startsWith('--profile='))
  ? [] : ['--release'];
const cargo = spawn(process.env.CARGO || 'cargo', [
  'build', '--locked', '--package', packageName, '--message-format=json-render-diagnostics', ...profile, ...args,
], {cwd: workspace, stdio: ['ignore', 'pipe', 'inherit']});
const [[status, signal], artifact] = await Promise.all([once(cargo, 'close'), addonArtifact(cargo.stdout)]);
if (status !== 0) throw new Error(`cargo build failed (${signal ?? `exit ${status}`})`);
if (!artifact) throw new Error(`Cargo did not report a shared library for ${packageName}`);
// The current desktop may still have the previous shared library memory-mapped.
const staging = new URL(`./omgui_app.${randomUUID()}.tmp`, import.meta.url);
try {
  await copyFile(artifact, staging);
  await rename(staging, output);
} finally {
  await rm(staging, {force: true});
}
