export const PROJECT_NOTE_STALE = 'Project notes changed on disk since they were loaded.';
export type NotesCloseAnswer = 'prompt' | 'allow' | 'cancel';

export interface ProjectNote {
  text: string;
  shared: boolean;
  revision: string;
}

export function parseNoteProject(value: unknown): string {
  // This is a project name, not a filesystem path. The legacy project store
  // encodes the name before using it as a filename.
  if (typeof value !== 'string' || value.length === 0 || value.length > 1024 || /[\0\uD800-\uDFFF]/u.test(value)) {
    throw new TypeError('Invalid project name');
  }
  return value;
}

export function isNoteRevision(value: unknown): value is string {
  return typeof value === 'string' && value.length === 64 && !/[^0-9a-f]/.test(value);
}

export function parseProjectNote(value: unknown): ProjectNote {
  if (value !== null && typeof value === 'object' && Reflect.ownKeys(value).length === 3 &&
      Object.hasOwn(value, 'text') && Object.hasOwn(value, 'shared') && Object.hasOwn(value, 'revision')) {
    const {text, shared, revision} = value as Record<string, unknown>;
    if (typeof text === 'string' && !/[\uD800-\uDFFF]/u.test(text) && typeof shared === 'boolean' && isNoteRevision(revision)) {
      return {text, shared, revision};
    }
  }
  throw new TypeError('Invalid project note');
}
