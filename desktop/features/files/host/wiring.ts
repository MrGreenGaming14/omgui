import type {DesktopHandle} from '../../../app/host/api';
import {filesRequests as requests} from '../shared/wiring';
import {listProjectFiles, readProjectFile, searchProjectFiles, type ProjectFilesNative} from './projectFiles';

export type {ProjectFilesNative};

export function registerFiles(handle: DesktopHandle, native: ProjectFilesNative,
  root: (session: string, project: string | undefined, protectData?: boolean) => Promise<string>) {
  handle(requests.listProjectFiles, async (_, session, segments, project) =>
    listProjectFiles(native, await root(session, project), segments));
  handle(requests.readProjectFile, async (_, session, segments, project) =>
    readProjectFile(native, await root(session, project), segments));
  handle(requests.searchProjectFiles, async (_, session, query, project) => {
    const folder = await root(session, project, true).catch(() => null);
    return folder === null ? {status: 'unavailable'} as const : searchProjectFiles(native, folder, query);
  });
}
