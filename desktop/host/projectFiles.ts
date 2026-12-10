import type {ProjectDirectoryResult, ProjectFileResult} from '../shared/projectFiles';

export interface ProjectFilesNative {
  projectFiles(root: string, segments: string[], read: boolean): Promise<string>;
}

/** The root must come from the host's registered-project lookup, never from IPC. */
export async function listProjectFiles(native: ProjectFilesNative, root: string, segments: string[]): Promise<ProjectDirectoryResult> {
  return JSON.parse(await native.projectFiles(root, segments, false)) as ProjectDirectoryResult;
}

export async function readProjectFile(native: ProjectFilesNative, root: string, segments: string[]): Promise<ProjectFileResult> {
  return JSON.parse(await native.projectFiles(root, segments, true)) as ProjectFileResult;
}
