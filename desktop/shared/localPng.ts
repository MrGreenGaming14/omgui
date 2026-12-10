export type LocalPngStatus = 'ready' | 'missing' | 'unsupported' | 'disallowed';

const maxDestinationLength = 4096;
const invalidText = /[\p{Cc}\p{Cf}\p{Cs}\p{Zl}\p{Zp}]/u;

function decodePath(value: string): string | null {
  if (!value || value.length > maxDestinationLength) return null;
  try {
    return decodeURIComponent(value);
  } catch {
    return null;
  }
}

export function referenceName(destination: string): string {
  const path = destination.split(/[?#]/, 1)[0];
  const decoded = decodePath(path) ?? path;
  const name = decoded.split(/[/\\]/).at(-1)?.trim();
  return name && !invalidText.test(name) ? name.slice(0, 256) : '';
}

export function isPngLink(destination: string): boolean {
  return /\.png$/i.test(referenceName(destination));
}

// A Markdown destination is untrusted pathname text, not a URL. Decode exactly
// once, reject ambiguous forms, and leave the absolute boundary to the host.
export function localPngPath(destination: string): string | 'unsupported' | 'disallowed' {
  const path = decodePath(destination);
  if (!path || path.startsWith('//') || /[:\\?#]/.test(path) || invalidText.test(path) ||
      path.split('/').includes('..')) return 'disallowed';
  if (!/\.png$/i.test(path)) return 'unsupported';
  return path;
}
