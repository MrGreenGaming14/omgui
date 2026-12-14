import type {ProjectDiff} from './projectDiff';
import {isProjectFilePath, isProjectFileSearchQuery, type ProjectDirectoryResult, type ProjectFileResult, type ProjectFileSearchResult} from './projectFiles';
import {assertTerminalCommand, type TerminalSnapshot} from './projectTerminal';
import {parseNoteProject} from './notes';
import {parseSessionId} from './sessionId';
import {requestsFor} from './request';

export interface ProjectToolsApi {
  /** `project` is the checkout the caller is presenting; the host refuses a chat that moved away from it. */
  listProjectFiles(session: string, segments: string[], project: string): Promise<ProjectDirectoryResult>;
  readProjectFile(session: string, segments: string[], project: string | undefined): Promise<ProjectFileResult>;
  searchProjectFiles(session: string, query: string): Promise<ProjectFileSearchResult>;
  projectDiff(session: string, project: string): Promise<ProjectDiff>;
  terminalStart(session: string, handle: string): Promise<TerminalSnapshot>;
  terminalRead(session: string, handle: string): Promise<TerminalSnapshot>;
  terminalSubmit(session: string, handle: string, command: string): Promise<void>;
  terminalStop(session: string, handle: string): Promise<void>;
}

function filePath(segments: unknown) {
  if (!isProjectFilePath(segments)) throw new TypeError('Invalid project file path');
  return segments;
}

function terminalTarget([session, handle]: readonly unknown[]): [string, string] {
  if (typeof handle !== 'string' || handle.length !== 36 ||
      !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(handle)) {
    throw new TypeError('Invalid terminal handle');
  }
  return [parseSessionId(session), handle];
}

const request = requestsFor<ProjectToolsApi>();

export const projectToolsRequests = {
  listProjectFiles: request('listProjectFiles', 3, ([session, segments, project]) =>
    [parseSessionId(session), filePath(segments), parseNoteProject(project)]),
  readProjectFile: request('readProjectFile', 3, ([session, segments, project]) => {
    const path = filePath(segments);
    if (!path.length) throw new TypeError('Choose a project file');
    // Transcript links can preview a file without an open Files tile.
    return [parseSessionId(session), path, project === undefined ? undefined : parseNoteProject(project)];
  }),
  searchProjectFiles: request('searchProjectFiles', 2, ([session, query]) => {
    if (!isProjectFileSearchQuery(query)) throw new TypeError('Invalid project file search query');
    return [parseSessionId(session), query];
  }),
  projectDiff: request('projectDiff', 2, ([id, project]) => [parseSessionId(id), parseNoteProject(project)]),
  terminalStart: request('terminalStart', 2, terminalTarget),
  terminalRead: request('terminalRead', 2, terminalTarget),
  terminalStop: request('terminalStop', 2, terminalTarget),
  terminalSubmit: request('terminalSubmit', 3, args => {
    const command = args[2];
    assertTerminalCommand(command);
    return [...terminalTarget(args), command];
  }),
};
