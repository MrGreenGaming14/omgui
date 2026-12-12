import {parseSessionId} from './sessionId';
import {requestsFor} from './request';
import {parseNoteProject} from './notes';
import {exactRecord, fitsUtf8, hexToken, record, utf8Text} from './validation';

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

const request = requestsFor<ProjectsApi>();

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

function parseCreateProjectInput(value: unknown): CreateProjectInput {
  const input = exactRecord(value, ['name', 'token', 'instructions'], 'Invalid new project input');
  const {name, token, instructions} = input;
  const text = utf8Text(instructions, MAX_PROJECT_INSTRUCTIONS_BYTES, 'project instructions');
  return {
    name: parseProjectNameInput(name),
    token: hexToken(token, 'project folder selection'),
    instructions: text,
  };
}

function parsePinnedProjectFileInput(value: unknown): PinnedProjectFile {
  const {path, note} = exactRecord(value, ['path'], 'Invalid pinned file', 'note');
  if (typeof path !== 'string' || !path.trim() || /[\0\uD800-\uDFFF]/u.test(path) || !fitsUtf8(path.trim(), MAX_PIN_PATH_BYTES)) {
    throw new TypeError('Invalid pinned file path');
  }
  const trimmedNote = note === undefined ? '' : utf8Text(note, MAX_PIN_NOTE_BYTES, 'pinned file note').trim();
  return trimmedNote ? {path: path.trim(), note: trimmedNote} : {path: path.trim()};
}

function parseProjectSettingsEdit(value: unknown): ProjectSettingsEdit {
  const {instructions, pinned, digestModel} = exactRecord(value, ['instructions', 'pinned', 'digestModel'], 'Invalid project settings');
  const text = utf8Text(instructions, MAX_PROJECT_INSTRUCTIONS_BYTES, 'project instructions');
  if (!Array.isArray(pinned) || pinned.length > MAX_PINNED_PROJECT_FILES) {
    throw new TypeError('Invalid pinned files list');
  }
  if (digestModel !== null && (typeof digestModel !== 'string' || /[\p{Cc}\uD800-\uDFFF]/u.test(digestModel) || !fitsUtf8(digestModel, MAX_MODEL_BYTES))) {
    throw new TypeError('Invalid digest model');
  }
  const trimmedModel = digestModel === null ? null : digestModel.trim() || null;
  return {
    instructions: text,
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
  const object = record(value, `pinned file at index ${index}`);
  const {path, note} = object;
  if (typeof path !== 'string' || (note !== undefined && note !== null && typeof note !== 'string')) {
    throw new TypeError(`Invalid pinned file at index ${index}`);
  }
  return typeof note === 'string' && note.length > 0 ? {path, note} : {path};
}

function parseProjectSessionResponse(value: unknown, index: number): ProjectSessionItem {
  const object = record(value, `project session at index ${index}`);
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
    const object = record(row, `project summary at index ${index}`);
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
  const object = record(JSON.parse(json), 'project overview');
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
