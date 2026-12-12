import {parseSessionId, type Request} from './ipc';
import {parseNoteProject} from './notes';

export const MAX_PROJECT_INSTRUCTIONS_BYTES = 256 * 1024;
export const MAX_PINNED_PROJECT_FILES = 256;
const MAX_PIN_PATH_BYTES = 1024;
const MAX_PIN_NOTE_BYTES = 2048;
const MAX_MODEL_BYTES = 256;

export interface ProjectSummary {
  name: string;
  cwd: string | null;
  sessions: number;
  lastActive: number;
}

export interface PinnedProjectFile {
  path: string;
  note?: string;
}

export type ProjectDigestState = 'missing' | 'fresh' | 'stale';

export interface ProjectSessionItem {
  id: string;
  title: string | null;
  harness: string | null;
  created: number;
  lastActive: number;
  turns: number;
  excluded: boolean;
  digestState: ProjectDigestState;
  digestModel: string | null;
  digestSummary: string | null;
  digestDecisions: string[];
}

export interface ProjectOverview {
  name: string;
  cwd: string | null;
  instructions: string;
  pinned: PinnedProjectFile[];
  digestModel: string | null;
  sessions: ProjectSessionItem[];
}

export interface ProjectSettingsEdit {
  instructions: string;
  pinned: PinnedProjectFile[];
  digestModel: string | null;
}

export interface ChosenProjectFolder {
  folder: string;
  token: string;
}

export interface ProjectWorkspace {
  folder: string | null;
  available: boolean;
}

export interface CreateProjectInput {
  name: string;
  token: string;
  instructions: string;
}

export interface ProjectsApi {
  listProjects(): Promise<ProjectSummary[]>;
  projectWorkspace(project: string): Promise<ProjectWorkspace>;
  projectOverview(project: string): Promise<ProjectOverview>;
  chooseProjectFolder(): Promise<ChosenProjectFolder | null>;
  createProject(input: CreateProjectInput): Promise<string>;
  setProjectFolder(project: string): Promise<string | null>;
  saveProjectSettings(project: string, edit: ProjectSettingsEdit): Promise<ProjectOverview>;
  setProjectSessionIncluded(sessionId: string, included: boolean): Promise<boolean>;
}

const utf8 = new TextEncoder();

function fitsUtf8(value: string, maxBytes: number): boolean {
  return value.length <= maxBytes && (value.length <= maxBytes / 3 ||
    !/[^\x00-\x7f]/.test(value) || utf8.encode(value).length <= maxBytes);
}

function request<Args extends unknown[]>(
  method: keyof ProjectsApi,
  arity: number,
  parse: (args: readonly unknown[]) => Args,
): Request<Args> {
  return {
    channel: `omgui:${method}`,
    parse(args) {
      if (args.length !== arity) throw new TypeError(`${method} expects ${arity} arguments`);
      return parse(args);
    },
  };
}

function record(value: unknown, message: string): Record<string, unknown> {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) {
    throw new TypeError(message);
  }
  return value as Record<string, unknown>;
}

function hasExactKeys(value: unknown, keys: readonly string[], message: string): Record<string, unknown> {
  const object = record(value, message);
  const proto: unknown = Object.getPrototypeOf(object);
  if ((proto !== Object.prototype && proto !== null) ||
      Reflect.ownKeys(object).length !== keys.length ||
      !keys.every(key => Object.hasOwn(object, key))) {
    throw new TypeError(message);
  }
  return object;
}

function parseProjectNameInput(value: unknown): string {
  if (typeof value !== 'string' || /[\p{Cc}\uD800-\uDFFF]/u.test(value)) {
    throw new TypeError('Invalid project name');
  }
  const trimmed = value.trim();
  if (!trimmed) {
    throw new TypeError('Invalid project name');
  }
  return parseNoteProject(trimmed);
}

function parseProjectFolderToken(value: unknown): string {
  if (typeof value !== 'string' || !/^[0-9a-f]{32}$/.test(value)) {
    throw new TypeError('Invalid project folder selection');
  }
  return value;
}

function parseCreateProjectInput(value: unknown): CreateProjectInput {
  const {name, token, instructions} = hasExactKeys(value, ['name', 'token', 'instructions'], 'Invalid new project input');
  if (typeof instructions !== 'string' || /[\0\uD800-\uDFFF]/u.test(instructions) || !fitsUtf8(instructions, MAX_PROJECT_INSTRUCTIONS_BYTES)) {
    throw new TypeError('Invalid project instructions');
  }
  return {
    name: parseProjectNameInput(name),
    token: parseProjectFolderToken(token),
    instructions,
  };
}

function parsePinnedProjectFileInput(value: unknown): PinnedProjectFile {
  const object = record(value, 'Invalid pinned file');
  const proto: unknown = Object.getPrototypeOf(object);
  const keys = Reflect.ownKeys(object);
  if ((proto !== Object.prototype && proto !== null) ||
      !Object.hasOwn(object, 'path') ||
      keys.some(key => key !== 'path' && key !== 'note')) {
    throw new TypeError('Invalid pinned file');
  }
  const {path, note} = object;
  if (typeof path !== 'string' || !path.trim() || /[\0\uD800-\uDFFF]/u.test(path) || !fitsUtf8(path.trim(), MAX_PIN_PATH_BYTES)) {
    throw new TypeError('Invalid pinned file path');
  }
  if (note !== undefined && (typeof note !== 'string' || /[\0\uD800-\uDFFF]/u.test(note) || !fitsUtf8(note, MAX_PIN_NOTE_BYTES))) {
    throw new TypeError('Invalid pinned file note');
  }
  const trimmedNote = typeof note === 'string' ? note.trim() : '';
  return trimmedNote ? {path: path.trim(), note: trimmedNote} : {path: path.trim()};
}

function parseProjectSettingsEdit(value: unknown): ProjectSettingsEdit {
  const {instructions, pinned, digestModel} = hasExactKeys(value, ['instructions', 'pinned', 'digestModel'], 'Invalid project settings');
  if (typeof instructions !== 'string' || /[\0\uD800-\uDFFF]/u.test(instructions) || !fitsUtf8(instructions, MAX_PROJECT_INSTRUCTIONS_BYTES)) {
    throw new TypeError('Invalid project instructions');
  }
  if (!Array.isArray(pinned) || pinned.length > MAX_PINNED_PROJECT_FILES) {
    throw new TypeError('Invalid pinned files list');
  }
  if (digestModel !== null && (typeof digestModel !== 'string' || /[\p{Cc}\uD800-\uDFFF]/u.test(digestModel) || !fitsUtf8(digestModel, MAX_MODEL_BYTES))) {
    throw new TypeError('Invalid digest model');
  }
  const trimmedModel = digestModel === null ? null : digestModel.trim() || null;
  return {
    instructions,
    pinned: pinned.map(parsePinnedProjectFileInput),
    digestModel: trimmedModel,
  };
}

export const projectsRequests = {
  listProjects: request('listProjects', 0, (): [] => []),
  projectWorkspace: request('projectWorkspace', 1, ([project]): [string] => [parseNoteProject(project)]),
  projectOverview: request('projectOverview', 1, ([project]): [string] => [parseNoteProject(project)]),
  chooseProjectFolder: request('chooseProjectFolder', 0, (): [] => []),
  createProject: request('createProject', 1, ([input]): [CreateProjectInput] => [parseCreateProjectInput(input)]),
  setProjectFolder: request('setProjectFolder', 1, ([project]): [string] => [parseNoteProject(project)]),
  saveProjectSettings: request('saveProjectSettings', 2, ([project, edit]): [string, ProjectSettingsEdit] => [
    parseNoteProject(project),
    parseProjectSettingsEdit(edit),
  ]),
  setProjectSessionIncluded: request('setProjectSessionIncluded', 2, ([sessionId, included]): [string, boolean] => {
    if (typeof included !== 'boolean') throw new TypeError('Invalid session context flag');
    return [parseSessionId(sessionId), included];
  }),
};

function isInt(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value);
}

function parseDigestState(value: unknown): ProjectDigestState {
  if (value === 'missing' || value === 'fresh' || value === 'stale') return value;
  throw new TypeError('Invalid project session digest state');
}

function parsePinnedFileResponse(value: unknown, index: number): PinnedProjectFile {
  const object = record(value, `Invalid pinned file at index ${index}`);
  const {path, note} = object;
  if (typeof path !== 'string' || (note !== undefined && note !== null && typeof note !== 'string')) {
    throw new TypeError(`Invalid pinned file at index ${index}`);
  }
  return typeof note === 'string' && note.length > 0 ? {path, note} : {path};
}

function parseProjectSessionResponse(value: unknown, index: number): ProjectSessionItem {
  const object = record(value, `Invalid project session at index ${index}`);
  const {
    id, title, harness, created, lastActive, turns, excluded, digestState, digestModel, digestSummary, digestDecisions,
  } = object;
  if (
    typeof id !== 'string' ||
    (title !== null && typeof title !== 'string') ||
    (harness !== null && typeof harness !== 'string') ||
    !isInt(created) ||
    !isInt(lastActive) ||
    !isInt(turns) || turns < 0 ||
    typeof excluded !== 'boolean' ||
    (digestModel !== null && typeof digestModel !== 'string') ||
    (digestSummary !== null && typeof digestSummary !== 'string') ||
    !Array.isArray(digestDecisions) ||
    !digestDecisions.every(item => typeof item === 'string')
  ) {
    throw new TypeError(`Invalid project session at index ${index}`);
  }
  return {
    id,
    title,
    harness,
    created,
    lastActive,
    turns,
    excluded,
    digestState: parseDigestState(digestState),
    digestModel,
    digestSummary,
    digestDecisions,
  };
}

export function parseProjectSummaries(json: string): ProjectSummary[] {
  const rows: unknown = JSON.parse(json);
  if (!Array.isArray(rows)) throw new TypeError('Expected a project summary array');
  return rows.map((row, index) => {
    const object = record(row, `Invalid project summary at index ${index}`);
    const {name, cwd, sessions, lastActive} = object;
    if (
      (cwd !== null && typeof cwd !== 'string') ||
      !isInt(sessions) || sessions < 0 ||
      !isInt(lastActive)
    ) {
      throw new TypeError(`Invalid project summary at index ${index}`);
    }
    return {
      name: parseNoteProject(name),
      cwd,
      sessions,
      lastActive,
    };
  });
}

export function parseProjectOverview(json: string): ProjectOverview {
  const object = record(JSON.parse(json), 'Invalid project overview');
  const {name, cwd, instructions, pinned, digestModel, sessions} = object;
  if (
    (cwd !== null && typeof cwd !== 'string') ||
    typeof instructions !== 'string' ||
    !Array.isArray(pinned) ||
    (digestModel !== null && typeof digestModel !== 'string') ||
    !Array.isArray(sessions)
  ) {
    throw new TypeError('Invalid project overview');
  }
  return {
    name: parseNoteProject(name),
    cwd,
    instructions,
    pinned: pinned.map(parsePinnedFileResponse),
    digestModel,
    sessions: sessions.map(parseProjectSessionResponse),
  };
}
