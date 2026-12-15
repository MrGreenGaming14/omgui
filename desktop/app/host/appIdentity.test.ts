import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  APP_USER_MODEL_ID, applyAppIdentity, handoffArguments, stableLauncher, windowAppDetails,
} from './appIdentity';

function apply(platform: NodeJS.Platform): string[] {
  const calls: string[] = [];
  applyAppIdentity({
    setAppUserModelId: id => { calls.push(`aumid:${id}`); },
    setName: name => { calls.push(`name:${name}`); },
  }, platform);
  return calls;
}

const install = 'C:\\Program Files\\OMGUI\\omgui.exe';
const versioned = 'C:\\Users\\local\\.local\\share\\omgui\\electron-updates\\versions\\app\\0.1.0-nightly.7\\payload\\omgui.exe';
const nextVersioned = 'C:\\Users\\local\\.local\\share\\omgui\\electron-updates\\versions\\app\\0.1.0-nightly.8\\payload\\omgui.exe';

test('win32 sets the app name and the AppUserModelID', () => {
  assert.deepEqual(apply('win32'), ['name:OMGUI', `aumid:${APP_USER_MODEL_ID}`]);
});

test('other platforms set only the app name', () => {
  for (const platform of ['linux', 'darwin'] as const) {
    assert.deepEqual(apply(platform), ['name:OMGUI']);
  }
});

test('the AppUserModelID is a single stable value for every channel', () => {
  assert.equal(APP_USER_MODEL_ID, 'MrGreenGaming14.OMGUI');
});

test('a launcher run is its own stable launcher', () => {
  assert.equal(stableLauncher(install, ['--foo']), install);
  assert.deepEqual(handoffArguments(['--foo'], install), ['--foo', `--omgui-launcher=${install}`]);
});

test('a handed-off build uses the launcher it was started with', () => {
  const argv = ['--foo', `--omgui-launcher=${install}`];
  assert.equal(stableLauncher(versioned, argv), install);
});

test('a repeated hand-off forwards the original launcher, not the versioned path', () => {
  const argv = handoffArguments([`--omgui-launcher=${versioned}`, '--foo'], install);
  assert.deepEqual(argv, ['--foo', `--omgui-launcher=${install}`]);
  assert.equal(stableLauncher(nextVersioned, argv), install);
});

test('a versioned build started on its own has no stable launcher or pin command', () => {
  assert.equal(stableLauncher(versioned, []), null);
  const details = windowAppDetails('win32', versioned, null);
  assert.deepEqual(details, {
    appId: APP_USER_MODEL_ID,
    appIconPath: siblingIcon(versioned),
  });
});

test('a known launcher supplies a quoted relaunch command and its own icon copy', () => {
  const details = windowAppDetails('win32', versioned, install);
  assert.deepEqual(details, {
    appId: APP_USER_MODEL_ID,
    appIconPath: siblingIcon(install),
    relaunchCommand: `"${install}"`,
    relaunchDisplayName: 'OMGUI',
  });
  assert.equal(details?.relaunchCommand, '"C:\\Program Files\\OMGUI\\omgui.exe"');
});

test('non-Windows windows get no app details', () => {
  assert.equal(windowAppDetails('linux', versioned, install), undefined);
});

function siblingIcon(executable: string): string {
  return `${executable.slice(0, Math.max(executable.lastIndexOf('\\'), executable.lastIndexOf('/')))}\\resources\\app\\dist\\assets\\omp.ico`;
}
