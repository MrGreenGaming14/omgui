import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdtempSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {FuseState, FuseV1Options} from '@electron/fuses';
import {
  PRODUCTION_FUSE_VALUES,
  productionFuseConfig,
  readProductionFuses,
  stampProductionFuses,
  verifyProductionFuses,
} from './production-fuses.mjs';

const SENTINEL = Buffer.from('dL7pKGdnNz796PbbjQWNKmHXBZaB9tsX');
const FUSE_COUNT = 9;
const script = fileURLToPath(new URL('./production-fuses.mjs', import.meta.url));

function wire(overrides = {}) {
  return Buffer.from(Array.from({length: FUSE_COUNT}, (_, option) => {
    const enabled = Object.hasOwn(overrides, option) ? overrides[option] : PRODUCTION_FUSE_VALUES[option];
    return enabled ? FuseState.ENABLE : FuseState.DISABLE;
  }));
}

function fakeElectron({wireBytes = wire(), version = 1} = {}) {
  return Buffer.concat([
    Buffer.from('binary-prefix'),
    SENTINEL,
    Buffer.from([version, wireBytes.length]),
    wireBytes,
    Buffer.from('binary-suffix'),
  ]);
}

function temporaryBinary(t, options) {
  const directory = mkdtempSync(join(tmpdir(), 'omgui-fuses-'));
  t.after(() => rmSync(directory, {recursive: true, force: true}));
  const executable = join(directory, 'omgui');
  writeFileSync(executable, fakeElectron(options));
  return executable;
}

test('production fuse policy disables Node execution, environment and inspector capabilities', () => {
  assert.equal(PRODUCTION_FUSE_VALUES[FuseV1Options.RunAsNode], false);
  assert.equal(PRODUCTION_FUSE_VALUES[FuseV1Options.EnableNodeOptionsEnvironmentVariable], false);
  assert.equal(PRODUCTION_FUSE_VALUES[FuseV1Options.EnableNodeCliInspectArguments], false);
  assert.equal(PRODUCTION_FUSE_VALUES[FuseV1Options.EnableCookieEncryption], true);
  assert.equal(PRODUCTION_FUSE_VALUES[FuseV1Options.EnableEmbeddedAsarIntegrityValidation], false);
  assert.equal(PRODUCTION_FUSE_VALUES[FuseV1Options.OnlyLoadAppFromAsar], false);
  assert.equal(PRODUCTION_FUSE_VALUES[FuseV1Options.LoadBrowserProcessSpecificV8Snapshot], false);
  assert.equal(PRODUCTION_FUSE_VALUES[FuseV1Options.GrantFileProtocolExtraPrivileges], true);
  assert.equal(PRODUCTION_FUSE_VALUES[FuseV1Options.WasmTrapHandlers], true);
  assert.equal(productionFuseConfig().strictlyRequireAllFuses, true);
  assert.equal(Object.keys(PRODUCTION_FUSE_VALUES).length, FUSE_COUNT);
});

test('stampProductionFuses rewrites the fuse wire and preserves surrounding bytes', async t => {
  const executable = temporaryBinary(t, {wireBytes: Buffer.from('101100011')});
  await assert.rejects(verifyProductionFuses(executable), /RunAsNode: expected disabled, got enabled/);
  assert.equal(await stampProductionFuses(executable), 1);
  const actual = await readProductionFuses(executable);
  assert.deepEqual(actual, {
    RunAsNode: FuseState.DISABLE,
    EnableCookieEncryption: FuseState.ENABLE,
    EnableNodeOptionsEnvironmentVariable: FuseState.DISABLE,
    EnableNodeCliInspectArguments: FuseState.DISABLE,
    EnableEmbeddedAsarIntegrityValidation: FuseState.DISABLE,
    OnlyLoadAppFromAsar: FuseState.DISABLE,
    LoadBrowserProcessSpecificV8Snapshot: FuseState.DISABLE,
    GrantFileProtocolExtraPrivileges: FuseState.ENABLE,
    WasmTrapHandlers: FuseState.ENABLE,
  });
  await verifyProductionFuses(executable);
  const bytes = readFileSync(executable);
  assert.ok(bytes.subarray(0, 13).equals(Buffer.from('binary-prefix')));
  assert.ok(bytes.subarray(bytes.length - 13).equals(Buffer.from('binary-suffix')));
});

test('verifyProductionFuses rejects every weakened fuse state', async t => {
  for (const option of [FuseV1Options.RunAsNode, FuseV1Options.EnableNodeOptionsEnvironmentVariable, FuseV1Options.EnableNodeCliInspectArguments]) {
    const executable = temporaryBinary(t, {wireBytes: wire({[option]: true})});
    await assert.rejects(verifyProductionFuses(executable), new RegExp(`${FuseV1Options[option]}: expected disabled, got enabled`));
  }
  for (const option of [FuseV1Options.EnableCookieEncryption, FuseV1Options.GrantFileProtocolExtraPrivileges, FuseV1Options.WasmTrapHandlers]) {
    const executable = temporaryBinary(t, {wireBytes: wire({[option]: false})});
    await assert.rejects(verifyProductionFuses(executable), new RegExp(`${FuseV1Options[option]}: expected enabled, got disabled`));
  }
  for (const option of [FuseV1Options.EnableEmbeddedAsarIntegrityValidation, FuseV1Options.OnlyLoadAppFromAsar, FuseV1Options.LoadBrowserProcessSpecificV8Snapshot]) {
    const executable = temporaryBinary(t, {wireBytes: wire({[option]: true})});
    await assert.rejects(verifyProductionFuses(executable), new RegExp(`${FuseV1Options[option]}: expected disabled, got enabled`));
  }
  const removed = wire();
  removed[FuseV1Options.RunAsNode] = FuseState.REMOVED;
  await assert.rejects(verifyProductionFuses(temporaryBinary(t, {wireBytes: removed})), /RunAsNode: expected disabled, got removed/);
});

test('stampProductionFuses fails closed on unconfigured fuses and verify rejects malformed wires', async t => {
  await assert.rejects(stampProductionFuses(temporaryBinary(t, {wireBytes: Buffer.from('1011000110')})), /strictlyRequireAllFuses/);
  await assert.rejects(verifyProductionFuses(temporaryBinary(t, {wireBytes: Buffer.from('101100011'), version: 2})), /Unsupported Electron fuse wire version 2/);
  await assert.rejects(verifyProductionFuses(temporaryBinary(t, {wireBytes: Buffer.from('10110001')})), /Unexpected Electron fuse wire length/);
  const directory = mkdtempSync(join(tmpdir(), 'omgui-fuses-'));
  t.after(() => rmSync(directory, {recursive: true, force: true}));
  const missing = join(directory, 'missing-sentinel');
  writeFileSync(missing, Buffer.from('no fuse sentinel here'));
  await assert.rejects(verifyProductionFuses(missing), /sentinel/);
});

test('production-fuses CLI stamps and verifies a packaged executable', t => {
  const executable = temporaryBinary(t, {wireBytes: Buffer.from('101100011')});
  execFileSync(process.execPath, [script, 'stamp', executable]);
  execFileSync(process.execPath, [script, 'verify', executable]);
});
