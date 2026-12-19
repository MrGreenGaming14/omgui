import {type Decoded, oneOf, int, record, text, stringOrNull, flag, project} from '../../../app/shared/validation';
import {parseProjectName} from '../../../app/shared/projectName';

export type ProjectSummary = Decoded<typeof summaryFields>;
export type ProjectSessionItem = Decoded<typeof sessionFields>;
export type ProjectOverview = Decoded<typeof overviewFields>;

export interface PinnedProjectFile {
  path: string;
  note?: string;
}

export interface ProjectSettingsEdit {
  revision: string;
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

export function settingsRevision(value: unknown): string {
  if (typeof value !== 'string' || !/^[a-f0-9]{64}$/.test(value)) throw new TypeError('Invalid project settings revision');
  return value;
}

const digestState = oneOf('missing', 'fresh', 'stale');

function timestamp(value: unknown, label: string) {
  return int(value, Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER, label);
}

function parsePinnedFileResponse(value: unknown, index: number): PinnedProjectFile {
  const object = record(value, `pinned file at index ${index}`);
  const {path, note} = object;
  if (typeof path !== 'string' || (note !== undefined && note !== null && typeof note !== 'string')) {
    throw new TypeError(`Invalid pinned file at index ${index}`);
  }
  return typeof note === 'string' && note.length > 0 ? {path, note} : {path};
}

const sessionFields = {
  id: (value: unknown, label: string) => text(value, label, Infinity),
  title: stringOrNull,
  harness: stringOrNull,
  created: timestamp,
  lastActive: timestamp,
  turns: (value: unknown, label: string) => int(value, 0, Number.MAX_SAFE_INTEGER, label),
  excluded: flag,
  digestState: (value: unknown) => digestState(value, 'project session digest state'),
  digestModel: stringOrNull,
  digestSummary: stringOrNull,
  digestDecisions(value: unknown, label: string): string[] {
    if (!Array.isArray(value) || !value.every(item => typeof item === 'string')) {
      throw new TypeError(`Invalid ${label}`);
    }
    return value;
  },
};

export const summaryFields = {
  name: parseProjectName,
  cwd: stringOrNull,
  sessions: (value: unknown, label: string) => int(value, 0, Number.MAX_SAFE_INTEGER, label),
  lastActive: timestamp,
};

export const overviewFields = {
  name: parseProjectName,
  cwd: stringOrNull,
  revision: settingsRevision,
  instructions: (value: unknown, label: string) => text(value, label, Infinity),
  pinned(value: unknown) {
    if (!Array.isArray(value)) throw new TypeError('Invalid project overview');
    return value.map(parsePinnedFileResponse);
  },
  digestModel: stringOrNull,
  sessions(value: unknown) {
    if (!Array.isArray(value)) throw new TypeError('Invalid project overview');
    return value.map((session, index) => project(sessionFields, session, `project session at index ${index}`));
  },
};

export interface ProjectActionsApi {
  renameProject(from: string, to: string): Promise<void>;
  deleteProject(project: string): Promise<void>;
}
