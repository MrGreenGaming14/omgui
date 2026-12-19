import { homedir, tmpdir } from "node:os";
import {absoluteDataDirectory, dataDirectoryPaths} from './platform';

interface DataDirHost {
  platform: NodeJS.Platform;
  env: NodeJS.ProcessEnv;
  homeDir: () => string;
  tempDir: () => string;
  cwd: string;
}

function osHome(homeDir: () => string): string | undefined {
  try {
    return homeDir();
  } catch {
    return undefined;
  }
}

export function resolveDataDir({
  platform, env = process.env, homeDir = homedir, tempDir = tmpdir, cwd,
}: Partial<DataDirHost> = {}): string {
  const path = dataDirectoryPaths(platform);

  const xdg = absoluteDataDirectory(path, env.XDG_DATA_HOME);
  if (xdg) return path.join(xdg, "omgui");

  const home = env.HOME || osHome(homeDir);
  if (home) return path.resolve(cwd ?? "", home, ".local", "share", "omgui");

  const base = absoluteDataDirectory(path, env.APPDATA) ?? absoluteDataDirectory(path, tempDir());
  if (!base) throw new Error("No absolute omgui data directory is available");
  return path.join(base, "omgui");
}
