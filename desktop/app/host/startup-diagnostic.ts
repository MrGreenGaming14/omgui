import {randomUUID} from 'node:crypto';
import {mkdir, open, rename, rm} from 'node:fs/promises';
import {join} from 'node:path';

export const STARTUP_DIAGNOSTIC_FILE = 'startup-diagnostic.json';

export const MAX_STARTUP_DIAGNOSTIC_BYTES = 1024;

export const STARTUP_STAGES = [
  'app-ready',
  'data-directory',
  'native-bindings',
  'update-handoff',
  'host-setup',
  'fast-refresh',
  'window-create',
  'renderer-load',
] as const;

export type StartupStage = (typeof STARTUP_STAGES)[number];

export interface StartupBuild {
  version: string;
  packaged: boolean;
  platform: string;
  arch: string;
}

export interface StartupDiagnosticRecord {
  schema: 1;
  build: {
    name: string;
    version: string;
    packaged: boolean;
    platform: string;
    arch: string;
  };
  stage: StartupStage;
  recordedAt: string;
}

const BUILD_NAME = 'OMGUI';
const KNOWN_PLATFORMS: Record<string, true> = {win32: true, linux: true, darwin: true};
const VERSION_PATTERN = /^[0-9A-Za-z][0-9A-Za-z.+_-]{0,63}$/;
const ARCH_PATTERN = /^[a-z0-9_-]{1,24}$/;
const ISO_TIME_PATTERN = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/;

export function startupDiagnosticPath(dataDir: string): string {
  return join(dataDir, STARTUP_DIAGNOSTIC_FILE);
}

export function buildStartupDiagnostic(
  stage: StartupStage,
  build: StartupBuild,
  now: Date = new Date(),
): StartupDiagnosticRecord {
  if (typeof stage !== 'string' || !(STARTUP_STAGES as readonly string[]).includes(stage)) {
    throw new TypeError('Invalid startup stage');
  }
  const time = now instanceof Date && Number.isFinite(now.getTime()) ? now.toISOString() : '';
  return {
    schema: 1,
    build: {
      name: BUILD_NAME,
      version: typeof build?.version === 'string' && VERSION_PATTERN.test(build.version) ? build.version : 'unknown',
      packaged: build?.packaged === true,
      platform: typeof build?.platform === 'string' && KNOWN_PLATFORMS[build.platform] === true ? build.platform : 'unknown',
      arch: typeof build?.arch === 'string' && ARCH_PATTERN.test(build.arch) ? build.arch : 'unknown',
    },
    stage,
    recordedAt: ISO_TIME_PATTERN.test(time) ? time : new Date(0).toISOString(),
  };
}

export function formatStartupDiagnostic(
  stage: StartupStage,
  build: StartupBuild,
  now: Date = new Date(),
): string {
  const content = `${JSON.stringify(buildStartupDiagnostic(stage, build, now))}\n`;
  if (Buffer.byteLength(content, 'utf8') > MAX_STARTUP_DIAGNOSTIC_BYTES) {
    throw new RangeError('Startup diagnostic exceeds its size bound');
  }
  return content;
}

export async function writeStartupDiagnostic(
  dataDir: string,
  stage: StartupStage,
  build: StartupBuild,
  now: Date = new Date(),
): Promise<void> {
  const content = formatStartupDiagnostic(stage, build, now);
  const path = startupDiagnosticPath(dataDir);
  await mkdir(dataDir, {recursive: true, mode: 0o700});
  const temp = `${path}.${randomUUID()}.tmp`;
  const file = await open(temp, 'wx', 0o600);
  try {
    try {
      await file.writeFile(content, 'utf8');
    } finally {
      await file.close();
    }
    await rename(temp, path);
  } catch (error) {
    await rm(temp, {force: true});
    throw error;
  }
}
