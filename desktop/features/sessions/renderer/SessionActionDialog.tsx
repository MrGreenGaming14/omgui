import {useEffect, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {SessionRow} from '../../../app/shared/api';
import {sessionTitle} from './history';

export type SessionAction = {kind: 'rename' | 'move' | 'delete'; row: SessionRow};

const noProject = '\0';
const actionNames = {rename: 'Rename session', move: 'Move to project', delete: 'Delete session'};

export interface SessionActionDialogProps {
  action: SessionAction;
  onClose: () => void;
  onChanged: (kind: SessionAction['kind'], id: string) => void;
}

export function SessionActionDialog({action: {kind, row}, onClose, onChanged}: SessionActionDialogProps) {
  const session = sessionTitle(row);
  const currentProject = row.project?.trim() || noProject;
  const [title, setTitle] = useState(row.title);
  const [project, setProject] = useState(currentProject);
  const [projects, setProjects] = useState<string[]>();
  const [loadError, setLoadError] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string>();

  useEffect(() => {
    if (kind !== 'move') return;
    let active = true;
    void window.omgui.listNoteProjects().then(found => {
      if (active) setProjects(found);
    }, () => {
      if (active) setLoadError(true);
    });
    return () => { active = false; };
  }, [attempt, kind]);

  const options = [{label: 'No project', value: noProject}, ...(projects ?? []).map(name => ({label: name, value: name}))];
  if (currentProject !== noProject && !projects?.includes(currentProject)) {
    options.push({label: currentProject, value: currentProject});
  }
  const canSubmit = !pending && (kind === 'rename' ? !!title.trim() && title.trim() !== row.title.trim()
    : kind === 'move' ? project !== currentProject : true);

  async function submit() {
    if (!canSubmit) return;
    setPending(true);
    setError(undefined);
    try {
      if (kind === 'rename') await window.omgui.renameSession(row.id, title);
      else if (kind === 'move') await window.omgui.moveSession(row.id, project === noProject ? null : project);
      else await window.omgui.deleteSession(row.id);
    } catch (error) {
      setError(error instanceof Error ? error.message : String(error));
      setPending(false);
      return;
    }
    onChanged(kind, row.id);
    onClose();
  }

  return <Dialog aria-label={actionNames[kind]} isOpen width="min(90vw, 27rem)" purpose={kind === 'delete' ? 'info' : 'form'}
    onOpenChange={open => { if (!open && !pending) onClose(); }}>
    <VStack gap={3}>
      <DialogHeader title={actionNames[kind]} />
      {kind === 'rename' && <TextInput label="Session name" value={title} onChange={setTitle}
        isReadOnly={pending} hasAutoFocus onEnter={() => void submit()} />}
      {kind === 'move' && <>
        <Selector label="Destination project" value={project} options={options} onChange={value => setProject(value ?? noProject)}
          isDisabled={pending} isLoading={!projects && !loadError} hasSearch={options.length > 8} />
        {loadError && <HStack gap={2} vAlign="center" wrap="wrap">
          <Text type="supporting" role="alert">Could not load projects.</Text>
          <Button label="Retry" size="sm" onClick={() => { setLoadError(false); setAttempt(n => n + 1); }} />
        </HStack>}
      </>}
      {kind === 'delete' && <Text as="p">Delete “{session}” and its local transcript? This cannot be undone.</Text>}
      {error && <Text type="supporting" role="alert">{error}</Text>}
      <HStack gap={2} hAlign="end">
        <Button label="Cancel" variant="ghost" isDisabled={pending} onClick={onClose} />
        <Button label={kind === 'move' ? 'Move session' : actionNames[kind]} isLoading={pending}
          isDisabled={!canSubmit && !pending} variant={kind === 'delete' ? 'destructive' : 'primary'} onClick={() => void submit()} />
      </HStack>
    </VStack>
  </Dialog>;
}
