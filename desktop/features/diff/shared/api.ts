export interface DiffApi {
  projectDiff(session: string, project: string): Promise<ProjectDiff>;
}

export type ProjectDiff =
  | {status: 'not-repository' | 'clean'}
  | {status: 'changed'; staged: DiffGroup; unstaged: DiffGroup; untracked: string[]};

type DiffGroup = {files: ProjectDiffFile[]; patch: string};

export type ProjectDiffFile = {
  path: string;
  previousPath?: string;
  added: number | null;
  removed: number | null;
};
