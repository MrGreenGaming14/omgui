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

/**
 * Up to 64 slash-separated, project-relative regular file paths.
 * Exact, prefix, then substring matches on basename or relative path are ranked
 * case-insensitively, with case-sensitive lexical ties. A slash scopes the
 * search to a project-relative folder. Build, dependency and VCS internals
 * are not searched. `partial` distinguishes a traversal limit from the
 * result limit; `unavailable` means the local project root could not be searched.
 */
export type ProjectFileSearchResult =
  | {status: 'complete'; paths: string[]}
  | {status: 'partial'; paths: string[]; limit: 'traversal' | 'results'}
  | {status: 'unavailable'};

const encoder = new TextEncoder();

export function isProjectFileSearchQuery(value: unknown): value is string {
  return typeof value === 'string' && value.length <= 1024 &&
    !value.startsWith('/') && !/[\\:\p{Cc}\p{Cs}]/u.test(value) &&
    !value.split('/').some(part => part === '.' || part === '..') &&
    encoder.encode(value).length <= 1024;
}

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
