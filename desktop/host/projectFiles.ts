import type {ProjectDirectoryResult, ProjectFileResult, ProjectFileSearchResult} from '../shared/projectFiles';

export interface ProjectFilesNative {
  projectFiles(root: string, segments: string[], read: boolean): Promise<string>;
  searchProjectFiles(root: string, query: string): Promise<string>;
}

/** The root must come from the host's registered-project lookup, never from IPC. */
export async function listProjectFiles(native: ProjectFilesNative, root: string, segments: string[]): Promise<ProjectDirectoryResult> {
  return JSON.parse(await native.projectFiles(root, segments, false)) as ProjectDirectoryResult;
}

export async function readProjectFile(native: ProjectFilesNative, root: string, segments: string[]): Promise<ProjectFileResult> {
  return JSON.parse(await native.projectFiles(root, segments, true)) as ProjectFileResult;
}

export async function searchProjectFiles(native: ProjectFilesNative, root: string, query: string): Promise<ProjectFileSearchResult> {
  return JSON.parse(await native.searchProjectFiles(root, query)) as ProjectFileSearchResult;
}
