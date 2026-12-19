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

export function imagePreviewPath(destination: string): string {
  return localImagePath(destination, true);
}

export function localImagePath(destination: string, windows: boolean): string | 'unsupported' | 'disallowed' {
  const path = decodePath(destination);
  if (!path || invalidText.test(path)) return 'disallowed';
  const driveAbsolute = windows && /^[a-z]:[/\\]/i.test(path);
  if ((!driveAbsolute && (path.startsWith('//') || path.includes('\\'))) ||
      /[:?#]/.test(driveAbsolute ? path.slice(2) : path) ||
      /(?:^|[/\\])\.\.(?:$|[/\\])/.test(path)) return 'disallowed';
  if (!rasterExtension.test(path)) return 'unsupported';
  return path;
}

export interface ImagesApi {
  sentImage(id: string, key: string): Promise<Uint8Array | null>;
  probeSessionImage(id: string, destination: string): Promise<LocalImageStatus>;
  readSessionImage(id: string, destination: string): Promise<InspectedImage | null>;
}
