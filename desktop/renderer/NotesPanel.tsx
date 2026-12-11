import {useEffect, useMemo, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {TextArea} from '@astryxdesign/core/TextArea';
import type {ProjectNote} from '../shared/notes';

const followActive = '\0';

type Editor = {
  project: string;
  base: ProjectNote;
  text: string;
  shared: boolean;
  pending?: 'save' | 'revert';
  error?: string;
};

function opened(project: string, base: ProjectNote): Editor {
  return {project, base, text: base.text, shared: base.shared};
}

function message(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}

function NotesError({children}: {children: string}) {
  return <VStack role="alert" style={{color: 'var(--color-error)'}}>
    <Text type="supporting" color="inherit">{children}</Text>
  </VStack>;
}

export function NotesPanel({project, onClose}: {project: string | null; onClose?: () => void}) {
  const [selected, setSelected] = useState<string | null>(null);
  const [projects, setProjects] = useState<string[]>([]);
  const [listError, setListError] = useState<string>();
  const [listAttempt, setListAttempt] = useState(0);
  const [choosing, setChoosing] = useState(false);
  const [chooseError, setChooseError] = useState<string>();
  const [editor, setEditor] = useState<Editor | null>(null);
  const [loadError, setLoadError] = useState<{project: string; text: string}>();
  const [loadAttempt, setLoadAttempt] = useState(0);

  const dirty = editor !== null && (editor.text !== editor.base.text || editor.shared !== editor.base.shared);
  const requested = selected ?? project;
  // Session changes must not replace an unsaved draft or retarget a pending write.
  const target = editor && (dirty || editor.pending) ? editor.project : requested;
  const note = editor?.project === target ? editor : null;
  const locked = dirty || !!note?.pending;
  const unavailable = loadError?.project === target ? loadError.text : undefined;

  useEffect(() => {
    let cancelled = false;
    setListError(undefined);
    void window.omgui.listNoteProjects().then(found => {
      if (!cancelled) setProjects(current => [...new Set([...found, ...current])]);
    }, error => {
      if (!cancelled) setListError(`Could not list projects. ${message(error)}`);
    });
    return () => { cancelled = true; };
  }, [listAttempt]);

  useEffect(() => {
    let cancelled = false;
    setEditor(null);
    setLoadError(undefined);
    if (target === null) return;
    void window.omgui.loadProjectNote(target).then(base => {
      if (!cancelled) setEditor(opened(target, base));
    }, error => {
      if (!cancelled) setLoadError({project: target, text: `Could not load notes. ${message(error)}`});
    });
    return () => { cancelled = true; };
  }, [target, loadAttempt]);

  const options = useMemo(() => {
    const known = new Set(projects);
    if (project) known.add(project);
    if (selected) known.add(selected);
    return [
      {label: 'Follow active project', value: followActive, description: project ?? undefined},
      ...Array.from(known, value => ({value, label: value})),
    ];
  }, [project, projects, selected]);

  async function choose() {
    setChoosing(true);
    setChooseError(undefined);
    try {
      const folder = await window.omgui.chooseNoteProject();
      if (folder !== null) {
        setProjects(current => current.includes(folder) ? current : [...current, folder]);
        setSelected(folder);
      }
    } catch (error) {
      setChooseError(`Could not open the project folder. ${message(error)}`);
    } finally {
      setChoosing(false);
    }
  }

  async function finish(action: 'save' | 'revert') {
    if (!note || note.pending || choosing || (!dirty && (action === 'save' || !note.error))) return;
    const working = {...note, pending: action, error: undefined};
    setEditor(working);
    try {
      // Read again on Revert so a conflict can be resolved without overwriting other edits.
      const base = action === 'save'
        ? await window.omgui.saveProjectNote(note.project, note.base.revision, note.text, note.shared)
        : await window.omgui.loadProjectNote(note.project);
      setEditor(current => current === working ? opened(note.project, base) : current);
    } catch (error) {
      const details = action === 'save'
        ? `Could not save notes. ${message(error)} Revert to load the saved version.`
        : `Could not revert notes. ${message(error)}`;
      setEditor(current => current === working ? {...note, error: details} : current);
    }
  }

  const status = note?.pending === 'save' ? 'Saving notes…'
    : note?.pending === 'revert' ? 'Reverting notes…'
    : dirty ? 'Unsaved changes. Save or revert before switching projects.'
    : note ? 'All changes saved' : 'Loading notes…';

  return (
    <VStack as="section" aria-label="Project notes" width="100%" minHeight={0} isScrollable padding={3} gap={3}
      style={{minWidth: 0, overflowWrap: 'anywhere'}}>
      <Selector label="Project" value={selected ?? followActive} options={options} width="100%" size="sm"
        isDisabled={locked || choosing || options.length === 1} hasSearch={options.length > 8} onChange={value => {
          setChooseError(undefined);
          setSelected(value === followActive ? null : value);
        }} />
      <HStack gap={2} wrap="wrap">
        <Button label="Choose project folder…" size="sm" isDisabled={locked} isLoading={choosing} onClick={() => void choose()} />
        {listError && <Button label="Retry listing projects" size="sm" variant="ghost" onClick={() => setListAttempt(n => n + 1)} />}
      </HStack>
      {listError && <NotesError>{listError}</NotesError>}
      {chooseError && <NotesError>{chooseError}</NotesError>}
      {target === null ? <Text as="p" color="secondary">Select a project or choose a folder to write notes without starting a session.</Text> : <>
        <Text as="p" type="supporting" color="secondary" maxLines={2} wordBreak="break-all">Notes for {target}</Text>
        {unavailable ? <VStack gap={2} align="start">
          <NotesError>{unavailable}</NotesError>
          <Button label="Retry loading notes" size="sm" onClick={() => setLoadAttempt(n => n + 1)} />
        </VStack> : <>
          {note && <>
            <TextArea key={note.project} label="Project notes" isLabelHidden width="100%" rows={8}
              placeholder="Features to try, open questions, plans…" value={note.text} isReadOnly={!!note.pending || choosing}
              onChange={text => setEditor({...note, text})} />
            <CheckboxInput label="Use notes as agent context" size="sm" value={note.shared} isDisabled={!!note.pending || choosing}
              description="Only saved notes with this setting enabled are shared with the agent."
              onChange={shared => setEditor({...note, shared})} />
            <HStack gap={2} wrap="wrap">
              <Button label="Save" size="sm" variant="primary" isDisabled={!dirty || choosing || note.pending === 'revert'}
                isLoading={note.pending === 'save'} onClick={() => void finish('save')} />
              <Button label="Revert" size="sm" variant="ghost" isDisabled={(!dirty && !note.error) || choosing || !!note.pending}
                onClick={() => void finish('revert')} />
            </HStack>
          </>}
          <VStack role="status"><Text type="supporting" color="secondary">{status}</Text></VStack>
          {note?.error && <NotesError>{note.error}</NotesError>}
        </>}
      </>}
      {onClose && <HStack hAlign="end">
        <Button label="Close" isDisabled={locked || choosing} onClick={onClose} />
      </HStack>}
    </VStack>
  );
}
