export const gitExecutable = process.platform === 'win32' ? 'git.exe' : 'git';

const enabled = /^(?:true|yes|on|1)$/i;

export function unsafeIndexComponent(part: string) {
  return process.platform === 'win32' && (/[\\:]|[. ]$/.test(part) || /^(?:con|prn|aux|nul|com\d|lpt\d)(?:\.|$)/i.test(part));
}

export function ignoreIndexCase(values: ReadonlyMap<string, string>) {
  return (process.platform === 'win32' || process.platform === 'darwin') && enabled.test(values.get('core.ignorecase') ?? '');
}

export function foldIndexKey(path: string, ignoreCase: boolean) {
  if (!ignoreCase) return path;
  return process.platform === 'darwin' ? path.replace(/[A-Z]+/g, letters => letters.toLowerCase()) : path.toLowerCase();
}

export function precomposeUnicode(values: ReadonlyMap<string, string>) {
  return process.platform === 'darwin' && enabled.test(values.get('core.precomposeunicode') ?? '');
}

export function scratchNameConfig(values: ReadonlyMap<string, string>) {
  return process.platform === 'darwin' && values.has('core.precomposeunicode')
    ? [`precomposeunicode = ${precomposeUnicode(values)}`] : [];
}
