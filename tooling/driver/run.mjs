import assert from 'node:assert/strict';
import {readFile, rm, symlink, writeFile} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {fileURLToPath, pathToFileURL} from 'node:url';
import {childRun, desktop, installFixture, isolate, script} from './isolation.mjs';
import {protocolLog} from './fixtures/codex.mjs';
import {protocolFrames} from './fixtures/journal.mjs';
import {measurements} from './metric.mjs';
import {scenarioResults} from './scenario-results.mjs';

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

async function outcomes(instance) {
  try {
    await verify(instance);
    return paths.map(check => ({check, status: 'passed'}));
  } catch (error) {
    console.error(error);
    const active = check.group && await readFile(join(instance.root, 'current-check'), 'utf8').catch(cause => {
      if (cause.code !== 'ENOENT') throw cause;
    });
    return scenarioResults(paths, active, error.message);
  }
}

const instance = await isolate();
let results;
try {
  results = await outcomes(instance);
  for (const [index, result] of results.entries()) measurements(instance.root, files[index], result);
} finally {
  try {
    await rm(instance.root, {recursive: true, force: true});
  } catch (error) {
    console.error(error);
    for (const result of results ?? []) {
      result.status = 'failed';
      result.message = [result.message, `Teardown failed: ${error.message}`].filter(Boolean).join('; ');
    }
  }
}
for (const result of results) {
  if (result.status === 'failed') process.exitCode = 1;
  console.log(JSON.stringify(result));
}
