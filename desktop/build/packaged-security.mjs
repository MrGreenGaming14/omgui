import { constants, existsSync, readFileSync, statSync } from 'node:fs';
import { copyFile, cp, writeFile } from 'node:fs/promises';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';
import {
  DEFAULT_DRIVER_TIMEOUT_MS,
  DEFAULT_PACKAGED_TIMEOUT_MS,
  appendLimited,
  createIsolation,
  createTemporaryRoot,
  ensureDisplay,
  expectedRendererUrl,
  inspectPackagedApp,
  listDescendantProcesses,
  nativeOutputPaths,
  parseDriverResult,
  readLinuxProcessSandbox,
  redactText,
  removeIsolation,
  runProcess,
  spawnManaged,
  tailText,
  terminateProcessTree,
  validateDriverResult,
  validateExecutablePath,
} from './packaged-security/core.mjs';

const scriptDir = dirname(fileURLToPath(import.meta.url));
const supportDir = join(scriptDir, 'packaged-security');

let total = 0;
const replacements = [];
for (const [value, token] of [
  [process.env.HOME, '<home>'],
  [process.env.USERPROFILE, '<home>'],
  [process.env.TEMP, '<temp>'],
  [process.env.TMP, '<temp>'],
]) {
  if (typeof value === 'string' && value.length > 0) replacements.push([value, token]);
}

function report(name, status, extra = {}) {
  total += 1;
  const entry = { check: name, status };
  for (const [key, value] of Object.entries(extra)) {
    if (typeof value === 'string') entry[key] = redactText(value, replacements);
    else if (value !== undefined) entry[key] = value;
  }
  console.log(JSON.stringify(entry));
}

let tempRoot;
let xvfb;
let packagedChild;
let currentCheck = 'harness.setup';
let failure = null;
let failureReported = false;

function assertIsolation(info, parentRoot, label) {
  const root = resolve(info.root);
  const parent = resolve(parentRoot);
  if (!(root === parent || root.startsWith(`${parent}${process.platform === 'win32' ? '\\' : '/'}`))) {
    throw new Error(`${label} isolation is outside the temporary root`);
  }
  for (const key of ['ELECTRON_RUN_AS_NODE', 'NODE_OPTIONS']) {
    if (Object.hasOwn(info.env, key)) throw new Error(`${label} environment retained ${key}`);
  }
  if (info.env.HOME !== join(info.root, 'home')) throw new Error(`${label} HOME is not isolated`);
  if (info.env.PATH !== join(info.root, 'bin')) throw new Error(`${label} PATH is not isolated`);
  if (info.env.OMGUI_NODE_KEY_STORE !== 'file') throw new Error(`${label} key store is not isolated`);
  if (info.env.HTTP_PROXY !== 'http://127.0.0.1:1' || info.env.HTTPS_PROXY !== 'http://127.0.0.1:1') {
    throw new Error(`${label} network proxy is not isolated`);
  }
  for (const directory of Object.values(info.directories)) {
    if (!existsSync(directory)) throw new Error(`${label} directory was not created`);
  }
}

async function verifyPackagedLaunch(app, env, platform, onPass, setStage) {
  const profile = join(dirname(env.HOME), 'user-data');
  const child = spawnManaged(app.executable, [`--user-data-dir=${profile}`], { cwd: app.root, env });
  packagedChild = child;
  let output = '';
  child.stdout?.on('data', chunk => { output = appendLimited(output, chunk); });
  child.stderr?.on('data', chunk => { output = appendLimited(output, chunk); });
  let exited = null;
  let spawnError = null;
  child.once('exit', (code, signal) => { exited = { code, signal }; });
  child.once('error', error => { spawnError = error; });
  const outputs = nativeOutputPaths(env);
  const diagnosticPath = join(outputs.dataDir, 'startup-diagnostic.json');
  const deadline = Date.now() + DEFAULT_PACKAGED_TIMEOUT_MS;
  let nativePassed = false;
  let nativeFiles = [];
  let rendererProcesses = null;
  let nextProcessCheck = 0;
  const describeExit = () => {
    const detail = tailText(redactText(output, replacements));
    return `${exited.signal ?? `exit ${exited.code}`}${detail ? `: ${detail}` : ''}`;
  };
  const checkDiagnostic = () => {
    if (!existsSync(diagnosticPath)) return;
    let stage = 'unknown';
    try {
      const record = JSON.parse(readFileSync(diagnosticPath, 'utf8'));
      if (record && typeof record.stage === 'string') stage = record.stage;
    } catch {}
    throw new Error(`Packaged application reported a startup failure at stage ${stage}`);
  };
  try {
    while (Date.now() < deadline) {
      if (spawnError) throw new Error(`Packaged executable could not start: ${spawnError.message}`);
      if (exited) throw new Error(`Packaged application exited during startup (${describeExit()})`);
      checkDiagnostic();
      const exact = [outputs.nodeKey, outputs.grants, outputs.peers];
      nativeFiles = exact.map(file => {
        const info = statSync(file, { throwIfNoEntry: false });
        return info?.isFile() === true && info.size > 0;
      });
      if (!nativePassed && nativeFiles.every(Boolean)) {
        nativePassed = true;
        onPass('packaged.launch', 'passed');
        onPass('packaged.native-addon', 'passed', { artifacts: nativeFiles.length });
        setStage('packaged.window');
      }
      if (!nativePassed) {
        await delay(100);
        continue;
      }
      if (Date.now() >= nextProcessCheck) {
        nextProcessCheck = Date.now() + 300;
        const processes = listDescendantProcesses(child.pid, { platform, imageName: basename(app.executable) });
        if (processes === null) {
          throw new Error('Could not inspect the packaged process tree; renderer window and sandbox cannot be verified');
        }
        const renderers = processes.filter(row => /(?:^|\s)--type=renderer(?:\s|$)/.test(row.cmdline));
        if (renderers.length > 0) {
          for (const row of renderers) {
            if (row.cmdline.includes('--no-sandbox')) throw new Error('Packaged renderer was launched with --no-sandbox');
            if (platform === 'linux') {
              const sandbox = readLinuxProcessSandbox(row.pid);
              if (!sandbox || sandbox.seccomp !== 2) throw new Error('Packaged renderer is not seccomp sandboxed');
            }
          }
          rendererProcesses = renderers;
        }
      }
      if (Array.isArray(rendererProcesses) && rendererProcesses.length > 0) {
        await delay(750);
        if (spawnError) throw new Error(`Packaged executable could not start: ${spawnError.message}`);
        if (exited) throw new Error(`Packaged application exited during startup (${describeExit()})`);
        checkDiagnostic();
        onPass('packaged.window', 'passed', { rendererProcesses: rendererProcesses.length });
        return { nativeFiles: nativeFiles.length, rendererProcesses: rendererProcesses.length };
      }
      await delay(100);
    }
    throw new Error(`Timed out waiting for packaged startup output (native:${nativePassed}, renderer:${Array.isArray(rendererProcesses) ? rendererProcesses.length : 'missing'})`);
  } finally {
    await terminateProcessTree(child, 5_000).catch(() => {});
    if (packagedChild === child) packagedChild = undefined;
  }
}

async function cleanup() {
  if (packagedChild) {
    await terminateProcessTree(packagedChild, 5_000).catch(() => {});
    packagedChild = undefined;
  }
  if (xvfb) {
    await xvfb.stop().catch(() => {});
    xvfb = undefined;
  }
  if (tempRoot) {
    await removeIsolation(tempRoot);
    tempRoot = undefined;
  }
}

try {
  if (process.argv.length !== 3) {
    throw new Error('Usage: node desktop/build/packaged-security.mjs <absolute path to extracted omgui[.exe]>');
  }
  const executable = validateExecutablePath(process.argv[2], process.platform);
  const app = await inspectPackagedApp(executable, process.platform);
  replacements.push([app.root, '<package>']);
  tempRoot = await createTemporaryRoot();
  replacements.push([tempRoot, '<isolated>']);
  xvfb = await ensureDisplay({ platform: process.platform });
  const driverIsolation = await createIsolation(tempRoot, {
    name: 'driver',
    platform: process.platform,
    display: xvfb.display,
  });
  const packagedIsolation = await createIsolation(tempRoot, {
    name: 'packaged',
    platform: process.platform,
    display: xvfb.display,
  });
  assertIsolation(driverIsolation, tempRoot, 'Driver');
  assertIsolation(packagedIsolation, tempRoot, 'Packaged');
  report('harness.isolation', 'passed');

  currentCheck = 'driver.run';
  const driverRoot = join(driverIsolation.root, 'package');
  await cp(app.root, driverRoot, { recursive: true, mode: constants.COPYFILE_FICLONE });
  const driverApp = join(driverRoot, 'resources', 'app');
  await copyFile(join(supportDir, 'driver.mjs'), join(driverApp, 'driver.mjs'));
  await writeFile(join(driverApp, 'package.json'), JSON.stringify({ ...app.manifest, main: 'driver.mjs' }));
  const resultFile = join(driverIsolation.root, 'result.json');
  const driverEnv = {
    ...driverIsolation.env,
    OMGUI_SECURITY_ROOT: driverIsolation.root,
    OMGUI_SECURITY_APP_MAIN: join(driverApp, app.manifest.main),
    OMGUI_SECURITY_EXPECTED_URL: expectedRendererUrl(driverApp),
    OMGUI_SECURITY_RESULT: resultFile,
    OMGUI_SECURITY_PROBE_PRELOAD: join(supportDir, 'probe-preload.cjs'),
  };
  const driverRun = await runProcess(
    join(driverRoot, basename(app.executable)),
    ['--disable-background-networking', '--disable-breakpad'],
    { cwd: driverRoot, env: driverEnv, timeoutMs: DEFAULT_DRIVER_TIMEOUT_MS, name: 'Electron security driver' },
  );
  const result = parseDriverResult(resultFile);
  let emittedFailure = false;
  if (result && Array.isArray(result.checks)) {
    for (const entry of result.checks) {
      if (!entry || typeof entry.check !== 'string') continue;
      const extra = entry.message ? { message: entry.message } : {};
      const status = entry.status === 'passed' ? 'passed' : 'failed';
      report(entry.check, status, extra);
      if (status !== 'passed') emittedFailure = true;
    }
  }
  if (!result) {
    const detail = tailText(redactText(`${driverRun.stderr}\n${driverRun.stdout}`, replacements));
    throw new Error(`Electron security driver exited without a report (${driverRun.code ?? driverRun.signal})${detail ? `: ${detail}` : ''}`);
  }
  try {
    validateDriverResult(result);
  } catch (error) {
    failureReported = emittedFailure;
    throw error;
  }
  if (driverRun.code !== 0) {
    failureReported = emittedFailure;
    throw new Error(`Electron security driver failed (${driverRun.code ?? driverRun.signal})`);
  }

  currentCheck = 'packaged.launch';
  await verifyPackagedLaunch(
    app,
    packagedIsolation.env,
    process.platform,
    (name, status, extra) => report(name, status, extra),
    stage => { currentCheck = stage; },
  );
} catch (error) {
  failure = error;
} finally {
  try {
    await cleanup();
    report('harness.teardown', 'passed');
  } catch (error) {
    report('harness.teardown', 'failed', { message: error instanceof Error ? error.message : String(error) });
    if (!failure) failure = error;
  }
}

if (failure) {
  const message = failure instanceof Error ? failure.message : String(failure);
  if (!failureReported) report(currentCheck, 'failed', { message });
  console.log(JSON.stringify({
    check: 'packaged-security',
    status: 'failed',
    message: redactText(message, replacements),
  }));
  process.exitCode = 1;
} else {
  console.log(JSON.stringify({
    check: 'packaged-security',
    status: 'passed',
    platform: process.platform,
    checks: total,
  }));
}
