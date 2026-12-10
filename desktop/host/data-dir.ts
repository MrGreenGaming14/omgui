import { homedir, tmpdir } from "node:os";
import { isAbsolute, join, parse, resolve } from "node:path";

function absoluteDir(path: string | undefined): string | undefined {
  if (!path || !isAbsolute(path)) return undefined;
  // On Windows, a leading slash without a volume still depends on the current drive.
  if (process.platform === "win32" && parse(path).root.length === 1) return undefined;
  return path;
}

function osHome(): string | undefined {
  try {
    return homedir();
  } catch {
    return undefined;
  }
}

export function resolveDataDir(): string {
  const xdg = absoluteDir(process.env.XDG_DATA_HOME);
  if (xdg) return join(xdg, "omgui");

  // The Rust host honors any nonempty HOME; anchor a relative one to the host cwd.
  const home = process.env.HOME || osHome();
  if (home) return resolve(home, ".local", "share", "omgui");

  const base = absoluteDir(process.env.APPDATA) ?? absoluteDir(tmpdir());
  if (!base) throw new Error("No absolute omgui data directory is available");
  return join(base, "omgui");
}
