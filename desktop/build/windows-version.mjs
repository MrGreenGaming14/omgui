import {execFileSync} from 'node:child_process';
import {readFileSync, realpathSync, renameSync, writeFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {parseArgs} from 'node:util';
import {NtExecutable, NtExecutableResource, Resource} from 'resedit';

export const PRODUCT_NAME = 'Oh My GUI';

const SEMVER_PATTERN = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;
const MAX_VERSION_PART = 65535;

export function parseNumericVersion(version) {
  if (typeof version !== 'string' || version.length === 0) {
    throw new Error('Release version must be a non-empty string');
  }
  const match = SEMVER_PATTERN.exec(version);
  if (!match) {
    throw new Error(`Invalid semantic version: ${version}`);
  }
  const major = Number(match[1]);
  const minor = Number(match[2]);
  const patch = Number(match[3]);
  for (const [label, value] of [['major', major], ['minor', minor], ['patch', patch]]) {
    if (!Number.isInteger(value) || value < 0 || value > MAX_VERSION_PART) {
      throw new RangeError(`Windows PE ${label} version out of 16-bit range: ${value}`);
    }
  }
  return {major, minor, patch, build: 0};
}

export function readPackagedManifest(manifestPath, releaseVersion = process.env.RELEASE_VERSION) {
  const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'));
  const version = manifest?.version;
  if (typeof version !== 'string' || version.length === 0) {
    throw new Error('Packaged manifest is missing a valid version');
  }
  parseNumericVersion(version);
  if (manifest?.productName !== PRODUCT_NAME) {
    throw new Error(`Packaged manifest productName ${String(manifest?.productName)} does not match ${PRODUCT_NAME}`);
  }
  if (releaseVersion && releaseVersion !== version) {
    throw new Error(`Packaged manifest version ${version} does not match release ${releaseVersion}`);
  }
  return {productName: manifest.productName, version};
}

function versionStringLanguages(vi) {
  if (typeof vi.getAllLanguagesForStringValues === 'function') {
    const langs = vi.getAllLanguagesForStringValues();
    if (Array.isArray(langs) && langs.length > 0) return langs;
  }
  const strings = Array.isArray(vi.data?.strings) ? vi.data.strings : Array.isArray(vi.strings) ? vi.strings : [];
  const langs = strings
    .filter(entry => typeof entry?.lang === 'number' && typeof entry?.codepage === 'number')
    .map(entry => ({lang: entry.lang, codepage: entry.codepage}));
  return langs.length > 0 ? langs : [{lang: 1033, codepage: 1200}];
}

export function applyWindowsVersionInfo(exeBytes, {version, productName = PRODUCT_NAME}) {
  const numeric = parseNumericVersion(version);
  const exe = NtExecutable.from(exeBytes, {ignoreCert: true});
  const res = NtExecutableResource.from(exe);
  const versions = Resource.VersionInfo.fromEntries(res.entries);
  if (versions.length === 0) {
    throw new Error('PE executable does not contain a VersionInfo resource');
  }
  for (const vi of versions) {
    const uniqueLangs = [...new Set(versionStringLanguages(vi).map(entry => entry.lang))];
    for (const lang of uniqueLangs) {
      vi.setProductVersion(numeric.major, numeric.minor, numeric.patch, numeric.build, lang);
    }
    for (const {lang, codepage} of versionStringLanguages(vi)) {
      vi.setStringValues(
        {lang, codepage},
        {
          ProductName: productName,
          ProductVersion: version,
        },
      );
    }
    vi.outputToResourceEntries(res.entries);
  }
  res.outputResource(exe);
  return Buffer.from(exe.generate());
}

export function setWindowsVersionInfo(exePath, {version, productName = PRODUCT_NAME}) {
  const fullPath = resolve(exePath);
  const updated = applyWindowsVersionInfo(readFileSync(fullPath), {version, productName});
  const tempPath = `${fullPath}.tmp`;
  writeFileSync(tempPath, updated);
  renameSync(tempPath, fullPath);
}

export function readWindowsVersionInfo(exePath) {
  if (process.platform !== 'win32') {
    throw new Error(`Windows version API validation requires win32 (got ${process.platform})`);
  }
  const fullPath = resolve(exePath);
  const script = [
    "$ErrorActionPreference = 'Stop'",
    '$info = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($env:OMGUI_VERSION_EXE)',
    '[pscustomobject]@{ProductName=$info.ProductName;ProductVersion=$info.ProductVersion;ProductMajorPart=$info.ProductMajorPart;ProductMinorPart=$info.ProductMinorPart;ProductBuildPart=$info.ProductBuildPart;ProductPrivatePart=$info.ProductPrivatePart} | ConvertTo-Json -Compress',
  ].join('\n');
  const stdout = execFileSync(
    'powershell.exe',
    ['-NoProfile', '-NonInteractive', '-Command', script],
    {
      encoding: 'utf8',
      env: {...process.env, OMGUI_VERSION_EXE: fullPath},
    },
  );
  return JSON.parse(stdout);
}

export function assertWindowsVersionInfo(actual, {version, productName = PRODUCT_NAME}) {
  const numeric = parseNumericVersion(version);
  const expected = {
    ProductName: productName,
    ProductVersion: version,
    ProductMajorPart: numeric.major,
    ProductMinorPart: numeric.minor,
    ProductBuildPart: numeric.patch,
    ProductPrivatePart: numeric.build,
  };
  for (const [key, value] of Object.entries(expected)) {
    if (actual?.[key] !== value) {
      throw new Error(`Windows PE ${key} mismatch: expected ${JSON.stringify(value)}, got ${JSON.stringify(actual?.[key])}`);
    }
  }
}

export function verifyWindowsVersionInfo(
  exePath,
  {version, productName = PRODUCT_NAME, read = readWindowsVersionInfo},
) {
  const actual = read(exePath);
  assertWindowsVersionInfo(actual, {version, productName});
  return actual;
}

export function resolveTargetMetadata({manifest, version, releaseVersion = process.env.RELEASE_VERSION}) {
  if (!manifest && !version) {
    throw new Error('Either --manifest or --version is required');
  }
  if (manifest) {
    const resolved = readPackagedManifest(manifest, releaseVersion);
    if (version && version !== resolved.version) {
      throw new Error(`Version ${version} does not match manifest version ${resolved.version}`);
    }
    return resolved;
  }
  parseNumericVersion(version);
  if (releaseVersion && releaseVersion !== version) {
    throw new Error(`Version ${version} does not match release ${releaseVersion}`);
  }
  return {productName: PRODUCT_NAME, version};
}

function main(argv) {
  const {values, positionals} = parseArgs({
    args: argv,
    options: {
      manifest: {type: 'string'},
      version: {type: 'string'},
    },
    allowPositionals: true,
  });
  const [command, exePath] = positionals;
  if (!command || !exePath || !['set', 'verify'].includes(command)) {
    throw new Error('Usage: node desktop/build/windows-version.mjs <set|verify> <exePath> <--manifest <path> | --version <version>>');
  }
  const {productName, version} = resolveTargetMetadata({manifest: values.manifest, version: values.version});
  if (command === 'set') {
    setWindowsVersionInfo(exePath, {productName, version});
  } else {
    verifyWindowsVersionInfo(exePath, {productName, version});
  }
}

if (process.argv[1] && realpathSync(resolve(process.argv[1])) === realpathSync(fileURLToPath(import.meta.url))) {
  main(process.argv.slice(2));
}
