/** Windows taskbar identity shared by every channel, shortcut, and updated build. */
export const APP_USER_MODEL_ID = 'MrGreenGaming14.OMGUI';

/** User-visible application name. */
export const APP_NAME = 'OMGUI';

const LAUNCHER_ARGUMENT = '--omgui-launcher=';

export interface AppIdentityHost {
  setAppUserModelId(id: string): void;
  setName(name: string): void;
}

/** The subset of Electron's `setAppDetails` options this module supplies. */
export interface WindowAppDetails {
  appId: string;
  appIconPath: string;
  relaunchCommand?: string;
  relaunchDisplayName?: string;
}

// Set the identity at module load so it precedes the single-instance lock, the
// updater hand-off relaunch, and any window. The relaunched build runs this
// same entry point, so every versioned executable inherits the same ID.
export function applyAppIdentity(host: AppIdentityHost, platform: NodeJS.Platform): void {
  host.setName(APP_NAME);
  if (platform === 'win32') host.setAppUserModelId(APP_USER_MODEL_ID);
}

// The updater runs each build from `electron-updates/versions/app/<version>/payload`.
function isVersionedPayload(execPath: string): boolean {
  const segments = execPath.toLowerCase().split(/[\\/]+/);
  const updates = segments.indexOf('electron-updates');
  return updates >= 0
    && segments[updates + 1] === 'versions'
    && segments[updates + 2] === 'app'
    && segments.indexOf('payload', updates + 3) >= 0;
}

// The launcher the user installed is the only executable whose path survives
// an update. A handed-off build receives that path from the process that
// relaunched it, so later hand-offs keep forwarding the original, never the
// versioned path they are running from.
export function stableLauncher(execPath: string, argv: readonly string[]): string | null {
  for (let index = argv.length - 1; index >= 0; index -= 1) {
    const argument = argv[index];
    if (argument.startsWith(LAUNCHER_ARGUMENT) && argument.length > LAUNCHER_ARGUMENT.length) {
      return argument.slice(LAUNCHER_ARGUMENT.length);
    }
  }
  return isVersionedPayload(execPath) ? null : execPath;
}

/** Arguments for the next hand-off, carrying the launcher path exactly once. */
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

// Windows pins the command and icon recorded on the window, not the running
// executable. A started build is the launcher itself; a handed-off build uses
// the launcher it was told about; a versioned build started on its own has no
// stable command, so it must not pin one.
export function windowAppDetails(platform: NodeJS.Platform, execPath: string, launcher: string | null): WindowAppDetails | undefined {
  if (platform !== 'win32') return undefined;
  return {
    appId: APP_USER_MODEL_ID,
    appIconPath: siblingIconPath(launcher ?? execPath),
    ...(launcher ? {relaunchCommand: `"${launcher}"`, relaunchDisplayName: APP_NAME} : {}),
  };
}
