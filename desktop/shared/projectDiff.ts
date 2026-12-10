export type ProjectDiff =
  | {status: 'not-repository' | 'clean'}
  | {status: 'changed'; files: ProjectDiffFile[]; patch: string};

export type ProjectDiffFile = {
  path: string;
  added: number | null;
  removed: number | null;
} | {path: string; untracked: true};
