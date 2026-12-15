export const APP_USER_MODEL_ID = 'MrGreenGaming14.OMGUI';

export const APP_NAME = 'OMGUI';

const LAUNCHER_ARGUMENT = '--omgui-launcher=';

export interface AppIdentityHost {
  setAppUserModelId(id: string): void;
  setName(name: string): void;
}

export interface WindowAppDetails {
  appId: string;
  appIconPath: string;
  relaunchCommand?: string;
  relaunchDisplayName?: string;
}

export function applyAppIdentity(host: AppIdentityHost, platform: NodeJS.Platform): void {
  host.setName(APP_NAME);
  if (platform === 'win32') host.setAppUserModelId(APP_USER_MODEL_ID);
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

export function windowAppDetails(platform: NodeJS.Platform, execPath: string, launcher: string | null): WindowAppDetails | undefined {
  if (platform !== 'win32') return undefined;
  return {
    appId: APP_USER_MODEL_ID,
    appIconPath: siblingIconPath(launcher ?? execPath),
    ...(launcher ? {relaunchCommand: `"${launcher}"`, relaunchDisplayName: APP_NAME} : {}),
  };
}
