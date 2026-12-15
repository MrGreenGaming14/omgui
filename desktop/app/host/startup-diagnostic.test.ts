import assert from 'node:assert/strict';
import {mkdir, mkdtemp, readdir, readFile, rm, stat} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {
  buildStartupDiagnostic,
  formatStartupDiagnostic,
  MAX_STARTUP_DIAGNOSTIC_BYTES,
  STARTUP_DIAGNOSTIC_FILE,
  startupDiagnosticPath,
  writeStartupDiagnostic,
} from './startup-diagnostic';

const build = {
  version: '0.1.1-nightly.48885966777',
  packaged: true,
  platform: 'win32',
  arch: 'x64',
};

test('builds a bounded record naming the build and startup stage', () => {
  const record = buildStartupDiagnostic('renderer-load', build, new Date('2026-12-15T12:34:56.789Z'));
  assert.deepEqual(record, {
    schema: 1,
    build: {
      name: 'OMGUI',
      version: '0.1.1-nightly.48885966777',
      packaged: true,
      platform: 'win32',
      arch: 'x64',
    },
    stage: 'renderer-load',
    recordedAt: '2026-12-15T12:34:56.789Z',
  });
  assert.ok(Buffer.byteLength(formatStartupDiagnostic('renderer-load', build), 'utf8') <= MAX_STARTUP_DIAGNOSTIC_BYTES);
});

test('redacts path-like build values and ignores extra caller fields at the write site', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'omgui-startup-diagnostic-'));
  try {
    const unsafe = {
      version: 'C:\\Users\\local\\AppData\\Local\\omgui\\0.1.0',
      packaged: true,
      platform: 'C:\\Users\\local',
      arch: 'secret/arch\nline',
      error: 'Error: ENOENT C:\\Users\\local\\profile\\secret-token',
      profile: '/home/local/.config',
    } as typeof build;
    const now = new Date('2026-12-15T12:34:56.789Z');
    await writeStartupDiagnostic(dir, 'native-bindings', unsafe, now);
    const raw = await readFile(startupDiagnosticPath(dir), 'utf8');
    assert.doesNotMatch(raw, /C:\\|Users|home\/local|secret|ENOENT|\n\n/);
    assert.deepEqual(JSON.parse(raw), {
      schema: 1,
      build: { name: 'OMGUI', version: 'unknown', packaged: true, platform: 'unknown', arch: 'unknown' },
      stage: 'native-bindings',
      recordedAt: '2026-12-15T12:34:56.789Z',
    });
  } finally {
    await rm(dir, {recursive: true, force: true});
  }
});

test('overwrites the fixed record without growing across failures', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'omgui-startup-diagnostic-'));
  try {
    const now = new Date('2026-12-15T12:34:56.789Z');
    await writeStartupDiagnostic(dir, 'app-ready', build, now);
    await writeStartupDiagnostic(dir, 'renderer-load', build, now);
    const replaced = await stat(startupDiagnosticPath(dir));
    assert.ok(replaced.size <= MAX_STARTUP_DIAGNOSTIC_BYTES);
    await writeStartupDiagnostic(dir, 'renderer-load', build, now);
    const repeated = await stat(startupDiagnosticPath(dir));
    assert.equal(repeated.size, replaced.size);
    assert.equal(JSON.parse(await readFile(startupDiagnosticPath(dir), 'utf8')).stage, 'renderer-load');
    assert.deepEqual(await readdir(dir), [STARTUP_DIAGNOSTIC_FILE]);
  } finally {
    await rm(dir, {recursive: true, force: true});
  }
});

test('rejects an unknown stage without writing a record', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'omgui-startup-diagnostic-'));
  try {
    await assert.rejects(
      writeStartupDiagnostic(dir, 'C:\\Users\\local' as never, build),
      /Invalid startup stage/,
    );
    assert.deepEqual(await readdir(dir), []);
  } finally {
    await rm(dir, {recursive: true, force: true});
  }
});

test('removes its temporary file when the destination cannot be replaced', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'omgui-startup-diagnostic-'));
  try {
    await mkdir(startupDiagnosticPath(dir));
    await assert.rejects(writeStartupDiagnostic(dir, 'renderer-load', build));
    assert.deepEqual(await readdir(dir), [STARTUP_DIAGNOSTIC_FILE]);
  } finally {
    await rm(dir, {recursive: true, force: true});
  }
});
