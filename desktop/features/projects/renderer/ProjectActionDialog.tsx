import {useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';

export type ProjectAction = {kind: 'rename' | 'delete'; project: string};

export interface ProjectActionDialogProps {
  action: ProjectAction;
  onClose: () => void;
  onChanged: (project: string, renamedTo?: string) => void;
}

export function ProjectActionDialog({action: {kind, project}, onClose, onChanged}: ProjectActionDialogProps) {
  const [name, setName] = useState(project);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string>();
  const renaming = kind === 'rename';
  const title = renaming ? 'Rename project' : 'Delete project';
  const next = name.trim();
  const canSubmit = !pending && (!renaming || (next !== '' && next !== project));

  async function submit() {
    if (!canSubmit) return;
    setPending(true);
    setError(undefined);
    try {
      if (renaming) await window.omgui.renameProject(project, next);
      else await window.omgui.deleteProject(project);
    } catch (error) {
      setError(error instanceof Error ? error.message : String(error));
      setPending(false);
      return;
    }
    onClose();
    onChanged(project, renaming ? next : undefined);
  }

  return <Dialog aria-label={title} isOpen width="min(90vw, 27rem)" purpose={renaming ? 'form' : 'info'}
    onOpenChange={open => { if (!open && !pending) onClose(); }}>
    <VStack gap={3}>
      <DialogHeader title={title} />
      {renaming ? <TextInput label="Project name" value={name} onChange={setName}
        isReadOnly={pending} hasAutoFocus onEnter={() => void submit()} /> : <Text as="p">
        Delete “{project}” and its instructions, notes and project pins? Its sessions will be kept without a project.
        Your project folder and session journals will not be deleted.
      </Text>}
      {error && <Text type="supporting" role="alert">{error}</Text>}
      <HStack gap={2} hAlign="end">
        <Button label="Cancel" variant="ghost" isDisabled={pending} onClick={onClose} />
        <Button label={title} isLoading={pending} isDisabled={!canSubmit && !pending}
          variant={renaming ? 'primary' : 'destructive'} onClick={() => void submit()} />
      </HStack>
    </VStack>
  </Dialog>;
}
