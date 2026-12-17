import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {copyFileSync, mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {
  PRODUCT_NAME,
  assertWindowsVersionInfo,
  parseNumericVersion,
  readPackagedManifest,
  resolveTargetMetadata,
  setWindowsVersionInfo,
  verifyWindowsVersionInfo,
} from './windows-version.mjs';

test('parseNumericVersion extracts 16-bit components for stable and nightly versions', () => {
  assert.deepEqual(parseNumericVersion('0.1.0'), {major: 0, minor: 1, patch: 0, build: 0});
  assert.deepEqual(parseNumericVersion('0.1.1-nightly.49065387588'), {major: 0, minor: 1, patch: 1, build: 0});
  assert.deepEqual(parseNumericVersion('12.34.56+meta.1'), {major: 12, minor: 34, patch: 56, build: 0});
});

test('parseNumericVersion rejects invalid or out-of-range versions', () => {
  assert.throws(() => parseNumericVersion(''), /non-empty string/);
  assert.throws(() => parseNumericVersion('1.2'), /Invalid semantic version/);
  assert.throws(() => parseNumericVersion('65536.0.0'), /16-bit range/);
  assert.throws(() => parseNumericVersion('0.65536.0'), /16-bit range/);
  assert.throws(() => parseNumericVersion('0.0.65536'), /16-bit range/);
});

test('readPackagedManifest validates productName, version, and RELEASE_VERSION', () => {
  const dir = mkdtempSync(join(tmpdir(), 'omgui-manifest-'));
  try {
    const manifestPath = join(dir, 'package.json');
    writeFileSync(
      manifestPath,
      JSON.stringify({name: 'omgui', productName: PRODUCT_NAME, version: '0.1.1-nightly.49065387588'}),
    );
    assert.deepEqual(
      readPackagedManifest(manifestPath, '0.1.1-nightly.49065387588'),
      {productName: PRODUCT_NAME, version: '0.1.1-nightly.49065387588'},
    );
    assert.throws(() => readPackagedManifest(manifestPath, '0.1.0'), /does not match release/);
    writeFileSync(
      manifestPath,
      JSON.stringify({name: 'omgui', productName: 'Electron', version: '0.1.0'}),
    );
    assert.throws(() => readPackagedManifest(manifestPath, ''), /does not match Oh My GUI/);
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
});

test('resolveTargetMetadata uses manifest or explicit version and fails closed', () => {
  const dir = mkdtempSync(join(tmpdir(), 'omgui-target-'));
  try {
    const manifestPath = join(dir, 'package.json');
    writeFileSync(
      manifestPath,
      JSON.stringify({name: 'omgui', productName: PRODUCT_NAME, version: '0.1.1-nightly.49065387588'}),
    );
    assert.deepEqual(
      resolveTargetMetadata({manifest: manifestPath, releaseVersion: ''}),
      {productName: PRODUCT_NAME, version: '0.1.1-nightly.49065387588'},
    );
    assert.throws(
      () => resolveTargetMetadata({manifest: manifestPath, version: '0.1.0', releaseVersion: ''}),
      /does not match manifest version/,
    );
    assert.deepEqual(
      resolveTargetMetadata({version: '0.1.0', releaseVersion: '0.1.0'}),
      {productName: PRODUCT_NAME, version: '0.1.0'},
    );
    assert.throws(
      () => resolveTargetMetadata({version: '0.1.0', releaseVersion: '0.1.1'}),
      /does not match release/,
    );
    assert.throws(() => resolveTargetMetadata({releaseVersion: ''}), /Either --manifest or --version is required/);
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
});

test('assertWindowsVersionInfo validates ProductName, full ProductVersion, and numeric product version', () => {
  const version = '0.1.1-nightly.49065387588';
  const valid = {
    ProductName: PRODUCT_NAME,
    ProductVersion: version,
    ProductMajorPart: 0,
    ProductMinorPart: 1,
    ProductBuildPart: 1,
    ProductPrivatePart: 0,
  };
  assertWindowsVersionInfo(valid, {version});
  assert.throws(() => assertWindowsVersionInfo({...valid, ProductName: 'Electron'}, {version}), /ProductName mismatch/);
  assert.throws(() => assertWindowsVersionInfo({...valid, ProductVersion: '0.1.1.0'}, {version}), /ProductVersion mismatch/);
  assert.throws(() => assertWindowsVersionInfo({...valid, ProductBuildPart: 0}, {version}), /ProductBuildPart mismatch/);
});

test('verifyWindowsVersionInfo delegates to the supplied version reader', () => {
  const version = '0.1.0';
  const expected = {
    ProductName: PRODUCT_NAME,
    ProductVersion: version,
    ProductMajorPart: 0,
    ProductMinorPart: 1,
    ProductBuildPart: 0,
    ProductPrivatePart: 0,
  };
  const actual = verifyWindowsVersionInfo('C:\\missing\\omgui.exe', {version, read: () => expected});
  assert.deepEqual(actual, expected);
});

function readAllFileVersionFields(exePath) {
  const script = [
    "$ErrorActionPreference = 'Stop'",
    '$info = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($env:OMGUI_VERSION_EXE)',
    '[pscustomobject]@{FileDescription=$info.FileDescription;InternalName=$info.InternalName;OriginalFilename=$info.OriginalFilename;FileVersion=$info.FileVersion;FileMajorPart=$info.FileMajorPart;FileMinorPart=$info.FileMinorPart;FileBuildPart=$info.FileBuildPart;FilePrivatePart=$info.FilePrivatePart} | ConvertTo-Json -Compress',
  ].join('\n');
  return JSON.parse(execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], {
    encoding: 'utf8',
    env: {...process.env, OMGUI_VERSION_EXE: exePath},
  }));
}

test('setWindowsVersionInfo updates ProductName and ProductVersion while preserving file identity fields', {skip: process.platform !== 'win32'}, () => {
  const dir = mkdtempSync(join(tmpdir(), 'omgui-pe-'));
  try {
    const exePath = join(dir, 'omgui.exe');
    const version = '0.1.1-nightly.49065387588';
    copyFileSync(process.execPath, exePath);
    const before = readAllFileVersionFields(exePath);
    setWindowsVersionInfo(exePath, {version});
    const info = verifyWindowsVersionInfo(exePath, {version});
    const after = readAllFileVersionFields(exePath);
    assert.equal(info.ProductName, PRODUCT_NAME);
    assert.equal(info.ProductVersion, version);
    assert.equal(info.ProductMajorPart, 0);
    assert.equal(info.ProductMinorPart, 1);
    assert.equal(info.ProductBuildPart, 1);
    assert.equal(info.ProductPrivatePart, 0);
    assert.deepEqual(after, before);
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
});
