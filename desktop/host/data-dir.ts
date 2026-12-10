import { homedir, tmpdir } from "node:os";
import { posix, win32 } from "node:path";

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
  platform = process.platform, env = process.env, homeDir = homedir, tempDir = tmpdir, cwd,
}: Partial<DataDirHost> = {}): string {
  const path = platform === "win32" ? win32 : posix;
  function absoluteDir(value: string | undefined): string | undefined {
    if (!value || !path.isAbsolute(value)) return undefined;
    // On Windows, a leading slash without a volume still depends on the current drive.
    if (platform === "win32" && path.parse(value).root.length === 1) return undefined;
    return value;
  }

  const xdg = absoluteDir(env.XDG_DATA_HOME);
  if (xdg) return path.join(xdg, "omgui");

  // The Rust host honors any nonempty HOME; anchor a relative one to the host cwd.
  const home = env.HOME || osHome(homeDir);
  if (home) return path.resolve(cwd ?? "", home, ".local", "share", "omgui");

  const base = absoluteDir(env.APPDATA) ?? absoluteDir(tempDir());
  if (!base) throw new Error("No absolute omgui data directory is available");
  return path.join(base, "omgui");
}
