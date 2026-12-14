import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  applyAppIdentity, handoffArguments, stableLauncher, windowAppDetails,
} from './appIdentity';

function apply(platform: NodeJS.Platform): string[] {
  const calls: string[] = [];
  applyAppIdentity({
    setAppUserModelId: id => { calls.push(`aumid:${id}`); },
    setName: name => { calls.push(`name:${name}`); },
  }, platform);
  return calls;
}

const appId = 'MrGreenGaming14.OMGUI';
const install = String.raw`C:\Program Files\OMGUI\omgui.exe`;
const versions = String.raw`C:\Users\local\.local\share\omgui\electron-updates\versions\app`;
const versioned = `${versions}\\0.1.0-nightly.7\\payload\\omgui.exe`;
const nextVersioned = `${versions}\\0.1.0-nightly.8\\payload\\omgui.exe`;

test('the app registers its stable Windows identity and only its name elsewhere', () => {
  assert.deepEqual(apply('win32'), ['name:OMGUI', `aumid:${appId}`]);
  for (const platform of ['linux', 'darwin'] as const) assert.deepEqual(apply(platform), ['name:OMGUI']);
});

test('repeated hand-offs retain the installed launcher and preserve unrelated arguments', () => {
  const flags = ['--foo'];
  const launcher = stableLauncher(install, flags);
  assert.equal(launcher, install);
  const expected = ['--foo', `--omgui-launcher=${install}`];
  const first = handoffArguments(flags, launcher);
  assert.deepEqual(first, expected);
  const inherited = stableLauncher(versioned, first);
  assert.equal(inherited, install);
  const next = handoffArguments([`--omgui-launcher=${versioned}`, '--foo'], inherited);
  assert.deepEqual(next, expected);
  assert.equal(stableLauncher(nextVersioned, next), install);
});

test('Windows pin details come from the installed launcher when known, not the update payload', () => {
  const launcher = stableLauncher(versioned, []);
  assert.equal(launcher, null);
  assert.deepEqual(windowAppDetails('win32', versioned, launcher), {
    appId, appIconPath: `${versions}\\0.1.0-nightly.7\\payload\\resources\\app\\dist\\assets\\omp.ico`,
  });
  assert.deepEqual(windowAppDetails('win32', versioned, install), {
    appId, appIconPath: String.raw`C:\Program Files\OMGUI\resources\app\dist\assets\omp.ico`,
    relaunchCommand: `"${install}"`, relaunchDisplayName: 'OMGUI',
  });
  assert.equal(windowAppDetails('linux', versioned, install), undefined);
});
