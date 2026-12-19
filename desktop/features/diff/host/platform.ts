export const gitExecutable = process.platform === 'win32' ? 'git.exe' : 'git';

export function unsafeIndexComponent(part: string) {
  return process.platform === 'win32' && (/[\\:]|[. ]$/.test(part) || /^(?:con|prn|aux|nul|com\d|lpt\d)(?:\.|$)/i.test(part));
}

export function ignoreIndexCase(values: ReadonlyMap<string, string>) {
  return process.platform === 'win32' && /^(?:true|yes|on|1)$/i.test(values.get('core.ignorecase') ?? '');
}
