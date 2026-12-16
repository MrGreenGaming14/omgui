import {realpathSync} from 'node:fs';
import {resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {FuseState, FuseV1Options, FuseVersion, flipFuses, getCurrentFuseWire} from '@electron/fuses';

export const PRODUCTION_FUSE_VALUES = Object.freeze({
  [FuseV1Options.RunAsNode]: false,
  [FuseV1Options.EnableCookieEncryption]: true,
  [FuseV1Options.EnableNodeOptionsEnvironmentVariable]: false,
  [FuseV1Options.EnableNodeCliInspectArguments]: false,
  [FuseV1Options.EnableEmbeddedAsarIntegrityValidation]: false,
  [FuseV1Options.OnlyLoadAppFromAsar]: false,
  [FuseV1Options.LoadBrowserProcessSpecificV8Snapshot]: false,
  [FuseV1Options.GrantFileProtocolExtraPrivileges]: true,
  [FuseV1Options.WasmTrapHandlers]: true,
});

const FUSE_OPTIONS = [
  [FuseV1Options.RunAsNode, 'RunAsNode'],
  [FuseV1Options.EnableCookieEncryption, 'EnableCookieEncryption'],
  [FuseV1Options.EnableNodeOptionsEnvironmentVariable, 'EnableNodeOptionsEnvironmentVariable'],
  [FuseV1Options.EnableNodeCliInspectArguments, 'EnableNodeCliInspectArguments'],
  [FuseV1Options.EnableEmbeddedAsarIntegrityValidation, 'EnableEmbeddedAsarIntegrityValidation'],
  [FuseV1Options.OnlyLoadAppFromAsar, 'OnlyLoadAppFromAsar'],
  [FuseV1Options.LoadBrowserProcessSpecificV8Snapshot, 'LoadBrowserProcessSpecificV8Snapshot'],
  [FuseV1Options.GrantFileProtocolExtraPrivileges, 'GrantFileProtocolExtraPrivileges'],
  [FuseV1Options.WasmTrapHandlers, 'WasmTrapHandlers'],
];

const EXPECTED_STATES = new Map(FUSE_OPTIONS.map(([option]) => [
  option, PRODUCTION_FUSE_VALUES[option] ? FuseState.ENABLE : FuseState.DISABLE,
]));

function stateName(state) {
  switch (state) {
    case FuseState.ENABLE: return 'enabled';
    case FuseState.DISABLE: return 'disabled';
    case FuseState.REMOVED: return 'removed';
    case FuseState.INHERIT: return 'inherit';
    default: return `unknown (${state})`;
  }
}

export function productionFuseConfig() {
  return {
    version: FuseVersion.V1,
    strictlyRequireAllFuses: true,
    ...PRODUCTION_FUSE_VALUES,
  };
}

export async function readProductionFuses(executable) {
  const wire = await getCurrentFuseWire(executable);
  if (wire.version !== FuseVersion.V1) {
    throw new Error(`Unsupported Electron fuse wire version ${wire.version} in ${executable}`);
  }
  const expectedKeys = FUSE_OPTIONS.map(([option]) => String(option));
  const actualKeys = Object.keys(wire).filter(key => key !== 'version').sort((a, b) => Number(a) - Number(b));
  if (actualKeys.length !== expectedKeys.length || actualKeys.some((key, index) => key !== expectedKeys[index])) {
    throw new Error(`Unexpected Electron fuse wire length in ${executable}: expected ${expectedKeys.length}, got ${actualKeys.length}`);
  }
  return Object.fromEntries(FUSE_OPTIONS.map(([option, name]) => [name, wire[option]]));
}

export async function verifyProductionFuses(executable) {
  const actual = await readProductionFuses(executable);
  const mismatches = [];
  for (const [option, name] of FUSE_OPTIONS) {
    const expected = EXPECTED_STATES.get(option);
    if (actual[name] !== expected) {
      mismatches.push(`${name}: expected ${stateName(expected)}, got ${stateName(actual[name])}`);
    }
  }
  if (mismatches.length) {
    throw new Error(`Production Electron fuses do not match in ${executable}: ${mismatches.join('; ')}`);
  }
  return actual;
}

export async function stampProductionFuses(executable) {
  const sentinels = await flipFuses(executable, productionFuseConfig());
  if (sentinels !== 1) {
    throw new Error(`Expected one Electron fuse sentinel in ${executable}, found ${sentinels}`);
  }
  await verifyProductionFuses(executable);
  return sentinels;
}

async function main(argv) {
  const [command, executable] = argv;
  if (!command || !executable || !['stamp', 'verify'].includes(command)) {
    throw new Error('Usage: node desktop/build/production-fuses.mjs <stamp|verify> <executable>');
  }
  if (command === 'stamp') await stampProductionFuses(executable);
  else await verifyProductionFuses(executable);
}

if (process.argv[1] && realpathSync(resolve(process.argv[1])) === realpathSync(fileURLToPath(import.meta.url))) {
  await main(process.argv.slice(2));
}
