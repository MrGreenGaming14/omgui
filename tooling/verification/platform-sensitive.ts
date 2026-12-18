import {spawnSync} from 'node:child_process';

const platformInputs = [
  [/\.rs$/, String.raw`\b(target_os|target_family)\b|cfg(_attr)?!?[[:space:]]*\(.*\b(windows|unix)\b|std::os::(windows|unix)`],
  [/\.(?:[cm]?[jt]s|[jt]sx)$/, String.raw`process\.platform|win32|os\.platform[[:space:]]*\(`],
  [/\.go$/, '^[[:space:]]*//go:build'],
  [/(?:^|\/)Cargo\.toml$/, String.raw`\[target\..*cfg\(`],
] as const;

export function platformSensitive(root: string, paths: string[], base: string, head: string) {
  if (paths.some(path => /(?:^|\/)(?:[^/]+\.lock|package-lock\.json|go\.(?:mod|work|(?:work\.)?sum)|rust-toolchain[^/]*)$|_(?:windows|unix)(?:_test)?\.go$/.test(path))) return true;
  for (const [file, pattern] of platformInputs) {
    const inputs = paths.filter(path => file.test(path));
    if (!inputs.length) continue;
    const result = spawnSync('git', ['--literal-pathspecs', 'grep', '-qE', pattern, base, head, '--', ...inputs], {cwd: root, encoding: 'utf8'});
    if (result.error) throw result.error;
    if (result.status === 0) return true;
    if (result.status !== 1) throw new Error(result.stderr);
  }
  return false;
}
