export interface FilesApi {
  listProjectFiles(session: string, segments: string[], project: string): Promise<ProjectDirectoryResult>;
  readProjectFile(session: string, segments: string[], project: string | undefined): Promise<ProjectFileResult>;
  searchProjectFiles(session: string, query: string, project: string): Promise<ProjectFileSearchResult>;
}

interface ProjectFileEntry {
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

const maxHrefLength = 3 * 4096 + 2;

export function parseTranscriptFileLink(href: string): string[] | undefined {
  if (href.length > maxHrefLength || /[?#]/.test(href)) return undefined;

  const segments = (href.startsWith('./') ? href.slice(2) : href).split('/');
  try {
    for (let i = 0; i < segments.length; i++) segments[i] = decodeURIComponent(segments[i]);
  } catch {
    return undefined;
  }
  return isProjectFilePath(segments) ? segments : undefined;
}
