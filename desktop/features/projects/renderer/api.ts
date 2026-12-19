export type ProjectAction = {kind: 'rename' | 'delete'; project: string};

export interface ProjectActionDialogProps {
  action: ProjectAction;
  onClose: () => void;
  onChanged: (project: string, renamedTo?: string) => void;
}
