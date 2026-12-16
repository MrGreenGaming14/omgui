import assert from 'node:assert/strict';
import {readFile, rm, symlink, writeFile} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {fileURLToPath, pathToFileURL} from 'node:url';
import {childRun, desktop, installFixture, isolate, script} from './isolation.mjs';
import {protocolLog} from './fixtures/codex.mjs';
import {protocolFrames} from './fixtures/journal.mjs';
import {measurements} from './metric.mjs';

const paths = process.argv.slice(2);
assert.ok(paths.length && paths.every(path => /^desktop\/features\/[\w-]+\/verify\/[\w-]+\.(runtime|lifecycle)\.mjs$/.test(path)),
  'Use node tooling/omgui-dev.mjs verify <feature>.<behavior>');
const files = paths.map(path => resolve(desktop, '..', path));
const modules = await Promise.all(files.map(file => import(pathToFileURL(file))));
const [check] = modules;
for (const entry of modules) {
  assert.equal(typeof entry.run, 'function', 'A runtime check must export run');
  assert.ok((entry.platforms ?? ['linux']).includes(process.platform), 'Unsupported verification platform');
  if (paths.length > 1) assert.ok(check.group && entry.group === check.group && !entry.verify, 'Incompatible checks');
}

async function verify({root, env, electron}) {
  const marker = join(root, 'verified');
  const args = ['--disable-background-networking', '--disable-breakpad'];
  if (process.env.OMGUI_SMOKE_NO_SANDBOX === '1') args.push('--no-sandbox');
  const theme = process.env.OMGUI_DEV_DARK === '1' ? ['--dark'] : [];
  if (process.platform !== 'win32') await symlink(process.execPath, join(env.PATH, 'node'));
  let launches = 0;
  async function open({timeout = 35_000, flags = [], switches = []} = {}) {
    await rm(marker, {force: true});
    const childEnv = {...env, OMGUI_CHECK_FILES: JSON.stringify(files)};
    await childRun(paths.join(', '), electron, [...args, ...switches, script, ...flags, ...theme], childEnv, timeout, {processGroup: true});
    assert.equal(await readFile(marker, 'utf8'), 'complete', 'Electron exited before verification completed');
    launches++;
  }
  const fixture = (name = 'codex', url = new URL('./fixtures/codex.mjs', import.meta.url)) => installFixture(env, name, url);
  async function journal(timeout = 12_000) {
    const seeder = fileURLToPath(new URL('./fixtures/seed.mjs', import.meta.url));
    await childRun('Seed isolated journal', process.execPath, [seeder, files[0]], env, timeout, {processGroup: true});
    await writeFile(protocolLog(root), '');
  }
  if (check.verify) {
    await check.verify({root, env, electron, open, fixture, journal});
  } else if (check.group) {
    await fixture();
    await journal();
    await open();
    assert.deepEqual(await protocolFrames(root), [], 'Read-only checks must not contact the harness');
  } else {
    await open();
  }
  assert.ok(launches, 'Scenario did not exercise Electron');
}

const instance = await isolate();
try {
  await verify(instance);
  const metrics = measurements(instance.root);
  for (const [index, check] of paths.entries()) {
    console.log(JSON.stringify({check, status: 'passed', metrics: metrics.get(files[index]) ?? []}));
  }
} catch (error) {
  console.error(error);
  const active = check.group && await readFile(join(instance.root, 'current-check'), 'utf8').catch(cause => {
    if (cause.code !== 'ENOENT') throw cause;
  });
  const metrics = measurements(instance.root);
  for (const [index, check] of paths.entries()) {
    const skipped = active !== undefined && index > Number(active);
    console.log(JSON.stringify({check, status: skipped ? 'skipped' : 'failed', metrics: metrics.get(files[index]) ?? [],
      message: skipped ? 'Earlier check failed in this group' : error.message}));
  }
  process.exitCode = 1;
} finally {
  await rm(instance.root, {recursive: true, force: true});
}
