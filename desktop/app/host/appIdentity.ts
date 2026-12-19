import {supportsAppUserModelId} from './platform';
export const APP_USER_MODEL_ID = 'MrGreenGaming14.OMGUI';

const APP_NAME = 'OMGUI';

const LAUNCHER_ARGUMENT = '--omgui-launcher=';

interface AppIdentityHost {
  setAppUserModelId(id: string): void;
  setName(name: string): void;
}

interface WindowAppDetails {
  appId: string;
  appIconPath: string;
  relaunchCommand?: string;
  relaunchDisplayName?: string;
}

export function applyAppIdentity(host: AppIdentityHost, platform?: NodeJS.Platform): void {
  host.setName(APP_NAME);
  if (supportsAppUserModelId(platform)) host.setAppUserModelId(APP_USER_MODEL_ID);
}

function isVersionedPayload(execPath: string): boolean {
  const segments = execPath.toLowerCase().split(/[\\/]+/);
  const updates = segments.indexOf('electron-updates');
  return updates >= 0
    && segments[updates + 1] === 'versions'
    && segments[updates + 2] === 'app'
    && segments.indexOf('payload', updates + 3) >= 0;
}

export function stableLauncher(execPath: string, argv: readonly string[]): string | null {
  for (let index = argv.length - 1; index >= 0; index -= 1) {
    const argument = argv[index];
    if (argument.startsWith(LAUNCHER_ARGUMENT) && argument.length > LAUNCHER_ARGUMENT.length) {
      return argument.slice(LAUNCHER_ARGUMENT.length);
    }
  }
  return isVersionedPayload(execPath) ? null : execPath;
}

export function handoffArguments(argv: readonly string[], launcher: string | null): string[] {
  const args = argv.filter(argument => !argument.startsWith(LAUNCHER_ARGUMENT));
  if (launcher) args.push(`${LAUNCHER_ARGUMENT}${launcher}`);
  return args;
}

function siblingIconPath(executable: string): string {
  const separator = Math.max(executable.lastIndexOf('\\'), executable.lastIndexOf('/'));
  const directory = separator >= 0 ? executable.slice(0, separator) : '';
  return `${directory}\\resources\\app\\dist\\assets\\omp.ico`;
}

export function windowAppDetails(execPath: string, launcher: string | null, platform?: NodeJS.Platform): WindowAppDetails | undefined {
  if (!supportsAppUserModelId(platform)) return undefined;
  return {
    appId: APP_USER_MODEL_ID,
    appIconPath: siblingIconPath(launcher ?? execPath),
    ...(launcher ? {relaunchCommand: `"${launcher}"`, relaunchDisplayName: APP_NAME} : {}),
  };
}
