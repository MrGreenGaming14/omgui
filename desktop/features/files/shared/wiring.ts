import {parseProjectName} from '../../../app/shared/projectName';
import {parseSessionId} from '../../../app/shared/sessionId';
import {requestsFor} from '../../../app/shared/request';
import {isProjectFilePath, isProjectFileSearchQuery, type ProjectDirectoryResult, type ProjectFileResult, type ProjectFileSearchResult} from './projectFiles';

export interface FilesApi {
  listProjectFiles(session: string, segments: string[], project: string): Promise<ProjectDirectoryResult>;
  readProjectFile(session: string, segments: string[], project: string | undefined): Promise<ProjectFileResult>;
  searchProjectFiles(session: string, query: string, project: string): Promise<ProjectFileSearchResult>;
}

function filePath(segments: unknown) {
  if (!isProjectFilePath(segments)) throw new TypeError('Invalid project file path');
  return segments;
}

const request = requestsFor<FilesApi>();

export const filesRequests = {
  listProjectFiles: request('listProjectFiles', 3, ([session, segments, project]) =>
    [parseSessionId(session), filePath(segments), parseProjectName(project)]),
  readProjectFile: request('readProjectFile', 3, ([session, segments, project]) => {
    const path = filePath(segments);
    if (!path.length) throw new TypeError('Choose a project file');
    return [parseSessionId(session), path, project === undefined ? undefined : parseProjectName(project)];
  }),
  searchProjectFiles: request('searchProjectFiles', 3, ([session, query, project]) => {
    if (!isProjectFileSearchQuery(query)) throw new TypeError('Invalid project file search query');
    return [parseSessionId(session), query, parseProjectName(project)];
  }),
};
