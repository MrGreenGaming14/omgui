export interface ProjectFileEntry {
  name: string;
  kind: 'directory' | 'file';
}

type ProjectPathError = {status: 'unavailable' | 'inaccessible'};

export type ProjectDirectoryResult =
  | {status: 'directory'; entries: ProjectFileEntry[]; truncated: boolean}
  | ProjectPathError;

export type ProjectFileResult =
  | {status: 'text'; text: string}
  | {status: 'binary' | 'tooLarge'}
  | ProjectPathError;

const encoder = new TextEncoder();

export function isProjectFilePath(value: unknown): value is string[] {
  if (!Array.isArray(value) || value.length > 64) return false;
  let bytes = 0;
  for (const segment of value) {
    if (typeof segment !== 'string' || !segment || segment.length > 255 ||
        segment === '.' || segment === '..' || /[\\/:\p{Cc}\p{Cs}]/u.test(segment)) return false;
    const length = encoder.encode(segment).length;
    if (length > 255) return false;
    bytes += length + 1;
  }
  return bytes <= 4096;
}
