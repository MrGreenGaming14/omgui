export type LocalImageStatus = 'ready' | 'missing' | 'unsupported' | 'disallowed';
export interface InspectedImage {
  bytes: Uint8Array;
  format: 'PNG' | 'JPEG' | 'WebP';
  width: number;
  height: number;
}

const maxDestinationLength = 4096;
const invalidText = /[\p{Cc}\p{Cf}\p{Cs}\p{Zl}\p{Zp}]/u;
const rasterExtension = /\.(?:png|jpe?g|webp)$/i;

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

export function isRasterLink(destination: string): boolean {
  return rasterExtension.test(referenceName(destination));
}

// A Markdown destination is untrusted pathname text, not a URL. Decode exactly
// once, reject ambiguous forms, and leave the absolute boundary to the host.
export function localImagePath(destination: string): string | 'unsupported' | 'disallowed' {
  const path = decodePath(destination);
  if (!path || path.startsWith('//') || /[:\\?#]/.test(path) || invalidText.test(path) ||
      path.split('/').includes('..')) return 'disallowed';
  if (!rasterExtension.test(path)) return 'unsupported';
  return path;
}
