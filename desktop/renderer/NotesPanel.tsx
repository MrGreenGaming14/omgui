import {useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type RefObject} from 'react';
import {createPortal} from 'react-dom';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {TextArea} from '@astryxdesign/core/TextArea';
import {PROJECT_NOTE_STALE, type NotesCloseAnswer, type ProjectNote} from '../shared/notes';

const followActive = '\0';
const replacementWarning = 'Reload saved notes replaces your unsaved text and sharing setting with the saved version.';

type Editor = {
  project: string;
  base: ProjectNote;
  text: string;
  shared: boolean;
  pending?: 'save' | 'reload';
  error?: string;
};

function opened(project: string, base: ProjectNote): Editor {
  return {project, base, text: base.text, shared: base.shared};
}

function hasChanges(editor: Editor | null) {
  return editor !== null && (editor.text !== editor.base.text || editor.shared !== editor.base.shared);
}

function message(error: unknown) {
  const text = error instanceof Error ? error.message : String(error);
  return text.replace(/^Error invoking remote method '[^']+': (?:Error: )?/, '');
}

function NotesError({children}: {children: string}) {
  return <VStack role="alert" style={{color: 'var(--color-error)'}}>
    <Text type="supporting" color="inherit">{children}</Text>
  </VStack>;
}

export function NotesPanel({project, onClose, closeRequest}: {
  project: string | null; onClose?: () => void; closeRequest?: RefObject<((id: number) => void) | null>;
}) {
  const [selected, setSelected] = useState<string | null>(null);
  const [projects, setProjects] = useState<string[]>([]);
  const [listError, setListError] = useState<string>();
  const [listAttempt, setListAttempt] = useState(0);
  const [choosing, setChoosing] = useState(false);
  const [chooseError, setChooseError] = useState<string>();
  const [editor, setEditor] = useState<Editor | null>(null);
  // A native close request must see edits even before React commits the next render.
  const currentEditor = useRef<Editor | null>(null);
  const writeEditor = useCallback((next: Editor | null) => {
    currentEditor.current = next;
    setEditor(next);
  }, []);
  const promptDescription = useId();
  const operation = useRef<Promise<boolean> | null>(null);
  const closeId = useRef<number | null>(null);
  const resolving = useRef(false);
  const [closing, setClosing] = useState(false);
  const [prompt, setPrompt] = useState(false);
  const [answering, setAnswering] = useState(false);
  const [closeError, setCloseError] = useState<string>();
  const [loadError, setLoadError] = useState<{project: string; text: string}>();
  const [loadAttempt, setLoadAttempt] = useState(0);

  const dirty = hasChanges(editor);
  const requested = selected ?? project;
  // Session changes must not replace an unsaved draft or retarget a pending write.
  const target = editor && (dirty || editor.pending) ? editor.project : requested;
  const note = editor?.project === target ? editor : null;
  const locked = dirty || !!note?.pending || closing;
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
    writeEditor(null);
    setLoadError(undefined);
    if (target === null) return;
    void window.omgui.loadProjectNote(target).then(base => {
      if (!cancelled) writeEditor(opened(target, base));
    }, error => {
      if (!cancelled) setLoadError({project: target, text: `Could not load notes. ${message(error)}`});
    });
    return () => { cancelled = true; };
  }, [target, loadAttempt, writeEditor]);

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

  function edit(values: Partial<Pick<Editor, 'text' | 'shared'>>) {
    const current = currentEditor.current;
    if (current && current.project === target && !operation.current && closeId.current === null && !choosing) {
      writeEditor({...current, ...values});
    }
  }

  function finish(action: 'save' | 'reload', duringClose = false): Promise<boolean> | undefined {
    const current = currentEditor.current;
    if (!current || operation.current || choosing || (!duringClose && closeId.current !== null) ||
        (!hasChanges(current) && (action === 'save' || !current.error))) return;
    const working = {...current, pending: action, error: undefined};
    writeEditor(working);
    const run = (async () => {
      try {
        const base = action === 'save'
          ? await window.omgui.saveProjectNote(current.project, current.base.revision, current.text, current.shared)
          : await window.omgui.loadProjectNote(current.project);
        if (currentEditor.current === working) writeEditor(opened(current.project, base));
        return true;
      } catch (error) {
        const details = message(error);
        const text = action === 'save' && details.endsWith(PROJECT_NOTE_STALE) ? PROJECT_NOTE_STALE
          : `Could not ${action === 'save' ? 'save' : 'reload'} notes. ${details}`;
        if (currentEditor.current === working) writeEditor({...current, error: text});
        return false;
      } finally {
        operation.current = null;
      }
    })();
    operation.current = run;
    return run;
  }

  async function answerClose(answer: NotesCloseAnswer) {
    const id = closeId.current;
    if (id === null || resolving.current) return;
    resolving.current = true;
    setAnswering(true);
    let accepted = false;
    try {
      await window.omgui.answerNotesClose(id, answer);
      accepted = true;
      if (answer === 'cancel') {
        closeId.current = null;
        setPrompt(false);
        setClosing(false);
        setCloseError(undefined);
      }
    } catch (error) {
      setCloseError(`Could not complete the window close request. ${message(error)}`);
    } finally {
      if (!accepted || answer !== 'allow') {
        resolving.current = false;
        setAnswering(false);
      }
    }
  }

  useLayoutEffect(() => {
    if (!closeRequest) return;
    closeRequest.current = async id => {
      closeId.current = id;
      // An in-flight save can make the editor clean, or leave it dirty on failure.
      setClosing(true);
      await operation.current;
      if (!hasChanges(currentEditor.current)) {
        void answerClose('allow');
        return;
      }
      setPrompt(true);
      await answerClose('prompt');
    };
    return () => { closeRequest.current = null; };
  });

  const status = note?.pending === 'save' ? 'Saving notes…'
    : note?.pending === 'reload' ? 'Reloading notes…'
    : dirty ? 'Unsaved changes. Save or reload saved notes before switching projects.'
    : note ? 'All changes saved' : 'Loading notes…';
  const closeBusy = !!operation.current || answering;
  const promptError = closeError ?? editor?.error;
  // Use the workspace document even if the tile is hidden or portaled into another window.
  const closeDialog = prompt && editor && createPortal(
    <Dialog aria-label="Unsaved project notes" aria-describedby={promptDescription} isOpen purpose="info" width="min(90vw, 30rem)"
      onOpenChange={open => { if (!open && !closeBusy) void answerClose('cancel'); }}>
      <VStack gap={3}>
        <DialogHeader title="Unsaved project notes" />
        <Text id={promptDescription} as="p" style={{overflowWrap: 'anywhere'}}>Save your changes to the notes for {editor.project} before closing?</Text>
        {editor.shared && !editor.base.shared &&
          <Text as="p">Saving will also share these notes with new chats in this project.</Text>}
        {promptError && <>
          <NotesError>{promptError}</NotesError>
          <Text as="p" type="supporting">Choose Keep editing to return to your draft in Notes.</Text>
        </>}
        <HStack gap={2} hAlign="end" wrap="wrap">
          <Button label="Keep editing" variant="ghost" isDisabled={closeBusy} onClick={() => void answerClose('cancel')} />
          <Button label="Discard" variant="destructive" isDisabled={closeBusy} onClick={() => void answerClose('allow')} />
          <Button label="Save" variant="primary" isDisabled={closeBusy} isLoading={editor.pending === 'save'}
            onClick={async () => {
              if (resolving.current) return;
              if (await finish('save', true)) await answerClose('allow');
            }} />
        </HStack>
      </VStack>
    </Dialog>, document.body);

  return (
    <><VStack as="section" aria-label="Project notes" width="100%" minHeight={0} isScrollable padding={3} gap={3}
      style={{minWidth: 0, overflowWrap: 'anywhere'}}>
      <Selector label="Project" value={selected ?? followActive} options={options} width="100%" size="sm"
        isDisabled={locked || choosing || options.length === 1} hasSearch={options.length > 8} onChange={value => {
          setChooseError(undefined);
          setSelected(value === followActive ? null : value);
        }} />
      <HStack gap={2} wrap="wrap">
        {window.omgui.webAccess && <Button label="Choose project folder…" size="sm" isDisabled={locked} isLoading={choosing} onClick={() => void choose()} />}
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
              placeholder="Features to try, open questions, plans…" value={note.text} isReadOnly={!!note.pending || choosing || closing}
              onChange={text => edit({text})} />
            <CheckboxInput label="Use notes as agent context" size="sm" value={note.shared} isDisabled={!!note.pending || choosing || closing}
              description="Only saved notes with this setting enabled are shared with the agent."
              onChange={shared => edit({shared})} />
            <HStack gap={2} wrap="wrap">
              <Button label="Save" size="sm" variant="primary" isDisabled={!dirty || choosing || closing || !!note.pending}
                isLoading={note.pending === 'save'} onClick={() => void finish('save')} />
              <Button label="Reload saved notes" size="sm" variant="ghost"
                isDisabled={(!dirty && !note.error) || choosing || closing || !!note.pending} onClick={() => void finish('reload')} />
            </HStack>
            {dirty && note.error !== PROJECT_NOTE_STALE && <Text type="supporting" color="secondary">{replacementWarning}</Text>}
          </>}
          <VStack role="status"><Text type="supporting" color="secondary">{status}</Text></VStack>
          {note?.error && <NotesError>{note.error === PROJECT_NOTE_STALE && dirty
            ? `${note.error} Copy any text you want to keep. ${replacementWarning}`
            : note.error}</NotesError>}
        </>}
      </>}
      {onClose && <HStack hAlign="end">
        <Button label="Close" isDisabled={locked || choosing} onClick={onClose} />
      </HStack>}
    </VStack>{closeDialog}</>
  );
}
