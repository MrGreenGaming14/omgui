import {requestsFor} from '../../../app/shared/request';
import {type ProjectsApi, type CreateProjectInput, type PinnedProjectFile, type ProjectSettingsEdit, settingsRevision} from './api';
import {parseProjectName} from '../../../app/shared/projectName';
import {exactRecord, utf8Text, hexToken, text, fitsUtf8, project} from '../../../app/shared/validation';
import {parseSessionId} from '../../../app/shared/sessionId';

const MAX_PROJECT_INSTRUCTIONS_BYTES = 256 * 1024;
const MAX_PINNED_PROJECT_FILES = 256;
const MAX_PIN_PATH_BYTES = 1024;
const MAX_PIN_NOTE_BYTES = 2048;
const MAX_MODEL_BYTES = 256;

const request = requestsFor<ProjectsApi>({
  activation: {
    chooseProjectFolder: 'Choosing a project folder requires a user gesture.',
    setProjectFolder: 'Changing a project folder requires a user gesture.',
  },
});

function parseProjectNameInput(value: unknown): string {
  if (typeof value !== 'string' || /[\p{Cc}\uD800-\uDFFF]/u.test(value)) {
    throw new TypeError('Invalid project name');
  }
  const trimmed = value.trim();
  if (!trimmed) {
    throw new TypeError('Invalid project name');
  }
  return parseProjectName(trimmed);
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
  const {revision, instructions, pinned, digestModel} = exactRecord(value,
    ['revision', 'instructions', 'pinned', 'digestModel'], 'Invalid project settings');
  const text = utf8Text(instructions, MAX_PROJECT_INSTRUCTIONS_BYTES, 'project instructions');
  if (!Array.isArray(pinned) || pinned.length > MAX_PINNED_PROJECT_FILES) {
    throw new TypeError('Invalid pinned files list');
  }
  if (digestModel !== null && (typeof digestModel !== 'string' || /[\p{Cc}\uD800-\uDFFF]/u.test(digestModel) || !fitsUtf8(digestModel, MAX_MODEL_BYTES))) {
    throw new TypeError('Invalid digest model');
  }
  const trimmedModel = digestModel === null ? null : digestModel.trim() || null;
  return {
    revision: settingsRevision(revision),
    instructions: text,
    pinned: pinned.map(parsePinnedProjectFileInput),
    digestModel: trimmedModel,
  };
}

export const projectsRequests = {
  listProjects: request('listProjects', 0, (): [] => []),
  projectWorkspace: request('projectWorkspace', 1, ([project]): [string] => [parseProjectName(project)]),
  projectOverview: request('projectOverview', 1, ([project]): [string] => [parseProjectName(project)]),
  chooseProjectFolder: request('chooseProjectFolder', 0, (): [] => []),
  createProject: request('createProject', 1, ([input]): [CreateProjectInput] => [parseCreateProjectInput(input)]),
  setProjectFolder: request('setProjectFolder', 1, ([project]): [string] => [parseProjectName(project)]),
  saveProjectSettings: request('saveProjectSettings', 2, ([project, edit]): [string, ProjectSettingsEdit] => [
    parseProjectName(project),
    parseProjectSettingsEdit(edit),
  ]),
  setProjectSessionIncluded: request('setProjectSessionIncluded', 2, ([sessionId, included]): [string, boolean] => {
    if (typeof included !== 'boolean') throw new TypeError('Invalid session context flag');
    return [parseSessionId(sessionId), included];
  }),
};
