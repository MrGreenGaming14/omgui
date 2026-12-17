import type {SessionRootNative} from './api';

export {workspaceBranch} from './workspaceBranch';
export {registerProjects, type ProjectsNative} from './projects';

export function projectRoot(native: SessionRootNative, dataDir: string) {
  return (session: string, project: string | undefined, protectData?: boolean) =>
    native.sessionProjectRoot(dataDir, session, protectData, project);
}
