import {join, posix, win32} from 'node:path';

export const bridgeExecutable = process.platform === 'win32' ? 'omgui-bridge.exe' : 'omgui-bridge';
export const usesFilesHelper = process.platform === 'darwin';
export const quitOnLastWindowClosed = process.platform !== 'darwin';
export const titleBarOptions = process.platform === 'linux' ? {titleBarStyle: 'hidden', titleBarOverlay: true} as const : {};

export function windowIconPath(directory: string) {
  return process.platform === 'win32' ? join(directory, 'assets', 'omp.ico') : undefined;
}

export function supportsAppUserModelId(platform = process.platform) {
  return platform === 'win32';
}

export function startupBuild(version: string, packaged: boolean) {
  return {version, packaged, platform: process.platform, arch: process.arch};
}

export function diagnosticPlatform(platform: string) {
  return platform === 'win32' || platform === 'linux' || platform === 'darwin' ? platform : 'unknown';
}

export function dataDirectoryPaths(platform = process.platform) {
  return platform === 'win32' ? win32 : posix;
}

export function absoluteDataDirectory(path: typeof posix, value: string | undefined) {
  if (!value || !path.isAbsolute(value)) return undefined;
  if (path === win32 && path.parse(value).root.length === 1) return undefined;
  return value;
}

const windowFloor = {floorWidth: 120, floorHeight: 48};
const windowsFloor = {floorWidth: 136, floorHeight: 39};

export function windowSizeFloor(platform = process.platform) {
  return platform === 'win32' ? windowsFloor : windowFloor;
}
