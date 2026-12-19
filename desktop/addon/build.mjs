import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {copyFile, mkdir, realpath, rename, rm} from 'node:fs/promises';
import {randomUUID} from 'node:crypto';
import {extname} from 'node:path';
import {createInterface} from 'node:readline';
import {bridgeExecutable, buildFilesHelper} from './platform.mjs';

const workspace = new URL('../../', import.meta.url);
const packageName = 'omgui-app-node';
const manifest = await realpath(new URL('./Cargo.toml', import.meta.url));
const nativeDir = new URL('../native/', import.meta.url);
const output = new URL('omgui_app.node', nativeDir);
const bridge = new URL(bridgeExecutable, nativeDir);
const filesHelper = buildFilesHelper ? new URL('omgui-files', nativeDir) : undefined;

async function addonArtifact(stdout) {
  let artifact;
  let helper;
  let files;
  for await (const line of createInterface({input: stdout, crlfDelay: Infinity})) {
    if (!line.startsWith('{')) {
      console.log(line);
      continue;
    }
    const message = JSON.parse(line);
    if (message.reason !== 'compiler-artifact') continue;
    if (message.target.name === 'omgui-bridge' && message.executable) helper = message.executable;
    if (message.target.name === 'omgui-files' && message.executable) files = message.executable;
    if (!message.target.crate_types.includes('cdylib')) continue;
    if (await realpath(message.manifest_path) !== manifest) continue;
    for (const filename of message.filenames) {
      if (!['.dll', '.dylib', '.so'].includes(extname(filename))) continue;
      if (artifact && artifact !== filename) throw new Error(`Cargo reported multiple ${packageName} libraries; build for one target`);
      artifact = filename;
    }
  }
  return {artifact, helper, files};
}

const args = process.argv.slice(2);
const profile = args.includes('--release') || args.some(arg => arg === '--profile' || arg.startsWith('--profile='))
  ? [] : ['--release'];
const cargo = spawn(process.env.CARGO || 'cargo', [
  'build', '--locked', '--package', packageName, '--package', 'omgui-mcp',
  ...(filesHelper ? ['--package', 'omgui-project-files'] : []),
  '--message-format=json-render-diagnostics', ...profile, ...args,
], {cwd: workspace, stdio: ['ignore', 'pipe', 'inherit']});
const [[status, signal], {artifact, helper, files}] = await Promise.all([once(cargo, 'close'), addonArtifact(cargo.stdout)]);
if (status !== 0) throw new Error(`cargo build failed (${signal ?? `exit ${status}`})`);
if (!artifact || !helper) throw new Error(`Cargo did not report both ${packageName} and omgui-bridge`);
if (filesHelper && !files) throw new Error('Cargo did not report omgui-files');
await mkdir(nativeDir, {recursive: true});
for (const [source, destination] of [[helper, bridge], ...(filesHelper ? [[files, filesHelper]] : []), [artifact, output]]) {
  const staging = new URL(`omgui_app.${randomUUID()}.tmp`, nativeDir);
  try {
    await copyFile(source, staging);
    await rename(staging, destination);
  } finally {
    await rm(staging, {force: true});
  }
}
