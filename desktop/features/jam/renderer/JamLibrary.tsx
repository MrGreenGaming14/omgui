import {client} from './client';
import {useLayoutEffect, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {TextArea} from '@astryxdesign/core/TextArea';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {JamLibraryRequest} from '../shared/api';

type GraphSource = {name: string; source: string};
type Confirmation = 'run' | 'discard-edit' | 'discard-close';

function focusButton(button: HTMLButtonElement | null) {
  button?.focus();
}

export function JamLibrary({sessionId, hasLiveRun, onRun}: {
  sessionId: string; hasLiveRun: boolean; onRun: () => void;
}) {
  const [isOpen, setIsOpen] = useState(false);
  const [names, setNames] = useState<string[]>();
  const [selected, setSelected] = useState<string | null>(null);
  const [preview, setPreview] = useState<GraphSource>();
  const [draft, setDraft] = useState<GraphSource>();
  const [confirm, setConfirm] = useState<Confirmation>();
  const [pending, setPending] = useState<JamLibraryRequest['kind']>();
  const [error, setError] = useState('');
  const [status, setStatus] = useState('');
  const inFlight = useRef<JamLibraryRequest>(undefined);

  useLayoutEffect(() => () => { inFlight.current = undefined; }, []);

  function close() {
    setIsOpen(false);
    setNames(undefined);
    setSelected(null);
    setPreview(undefined);
    setDraft(undefined);
    setConfirm(undefined);
    setError('');
    setStatus('');
  }

  async function request(action: JamLibraryRequest) {
    if (inFlight.current) return;
    inFlight.current = action;
    setPending(action.kind);
    setError('');
    setStatus('');
    if (action.kind === 'open') setPreview(undefined);
    try {
      const result = await client().jamLibrary(sessionId, action);
      if (inFlight.current !== action) return;
      setNames(result.names);
      if (action.kind === 'run') {
        close();
        onRun();
      } else if (action.kind === 'open' || action.kind === 'save') {
        if (result.source === undefined) throw new Error('No graph source was returned.');
        setPreview({name: action.name, source: result.source});
        setSelected(action.name);
        setDraft(undefined);
        setStatus(action.kind === 'save' ? `Saved “${action.name}” as a new copy.` : `Opened “${action.name}”.`);
      }
    } catch (reason) {
      if (inFlight.current !== action) return;
      setConfirm(undefined);
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      if (inFlight.current === action) {
        inFlight.current = undefined;
        setPending(undefined);
      }
    }
  }

  const dirty = !!draft && (draft.source !== preview?.source || draft.name !== '');
  const copyName = draft?.name.trim() ?? '';
  const nameTaken = !!names?.includes(copyName);

  function exit(closeLibrary: boolean) {
    if (inFlight.current) return;
    if (confirm) {
      setConfirm(undefined);
    } else if (dirty) {
      setConfirm(closeLibrary ? 'discard-close' : 'discard-edit');
    } else if (closeLibrary) {
      close();
    } else {
      setDraft(undefined);
      setError('');
    }
  }

  return <>
    <Button label="Saved jams" size="sm" variant="secondary" aria-haspopup="dialog" onClick={() => {
      setIsOpen(true);
      void request({kind: 'list'});
    }} />
    {isOpen && <Dialog isOpen width="min(92vw, 46rem)" maxHeight="85dvh" purpose="form"
      onOpenChange={open => { if (!open) exit(true); }}>
      <VStack gap={3}>
        <DialogHeader title="Saved jams" subtitle="Open, edit or run a saved graph from this project." />
        {confirm && preview ? <>
          <Text as="p" weight="semibold">{confirm === 'run' ? `Run “${preview.name}”?` : 'Discard this unsaved copy?'}</Text>
          <Text as="p">{confirm === 'run'
            ? 'This starts a Jam run in this conversation using its current permissions. Ask first still requires approval.'
            : 'Changes to the TOML and copy name will be lost. The saved graph will not change.'}</Text>
          {confirm === 'run' && hasLiveRun && <Text role="status">Finish or cancel the active run first.</Text>}
          <HStack hAlign="end" gap={2} wrap="wrap">
            <Button label="Back" variant="ghost" ref={focusButton} isDisabled={!!pending} onClick={() => setConfirm(undefined)} />
            {confirm === 'run'
              ? <Button label="Start run" variant="primary" isLoading={pending === 'run'} isDisabled={hasLiveRun}
                onClick={() => { if (!hasLiveRun) void request({kind: 'run', ...preview}); }} />
              : <Button label="Discard changes" variant="destructive" onClick={() => {
                if (confirm === 'discard-close') close();
                else { setDraft(undefined); setConfirm(undefined); setError(''); }
              }} />}
          </HStack>
        </> : <>
          {pending === 'list' && <Text role="status">Loading saved jams…</Text>}
          {names && (names.length === 0 ? <Text>No saved jams in this project.</Text> : <HStack align="end" gap={2} wrap="wrap">
            <Selector label="Project graph" placeholder="Choose a saved jam" options={names} value={selected}
              hasClear hasSearch isDisabled={!!pending || !!draft} onChange={name => {
                setSelected(name);
                setPreview(undefined);
                setError('');
                setStatus('');
              }} />
            <Button label="Open" variant="secondary" isLoading={pending === 'open'} isDisabled={!selected || !!draft || (!!pending && pending !== 'open')}
              onClick={() => { if (selected) void request({kind: 'open', name: selected}); }} />
          </HStack>)}
          {preview && <>
            <Text as="h3" weight="semibold" style={{overflowWrap: 'anywhere'}}>{preview.name}</Text>
            {draft ? <>
              <TextArea label="Edit graph TOML" value={draft.source} width="100%" rows={12} hasAutoFocus
                hasSpellCheck={false} isReadOnly={!!pending} onChange={source => setDraft({...draft, source})} />
              <TextInput label="Copy name" description="Save a new project graph without changing the original."
                value={draft.name} isReadOnly={!!pending} hasSpellCheck={false}
                status={nameTaken ? {type: 'error', message: 'Choose a name that is not already in this project.'} : undefined}
                onChange={name => setDraft({...draft, name})} />
            </> : <TextArea label="Saved graph TOML" value={preview.source} width="100%" rows={12}
              description="Read-only preview of the full source, including node IDs and edge outcomes." isReadOnly hasSpellCheck={false} />}
          </>}
          {error && <Text role="alert" style={{overflowWrap: 'anywhere'}}>{error}</Text>}
          {status && <Text role="status">{status}</Text>}
          {!draft && preview && hasLiveRun && <Text type="supporting">Finish or cancel the active run before starting another.</Text>}
          <HStack hAlign="end" gap={2} wrap="wrap">
            <Button label="Close" variant="ghost" isDisabled={!!pending} onClick={() => exit(true)} />
            {!names && error && <Button label="Retry" variant="secondary" onClick={() => void request({kind: 'list'})} />}
            {preview && (draft ? <>
              <Button label="Cancel edit" variant="ghost" isDisabled={!!pending} onClick={() => exit(false)} />
              <Button label="Save copy" variant="primary" isLoading={pending === 'save'} isDisabled={!copyName || nameTaken || !draft.source.trim()}
                onClick={() => void request({kind: 'save', from: preview.name, name: copyName, source: draft.source})} />
            </> : <>
              <Button label="Edit TOML" variant="secondary" onClick={() => {
                setError(''); setStatus(''); setDraft({name: '', source: preview.source});
              }} />
              <Button label="Run" variant="secondary" isDisabled={hasLiveRun} onClick={() => {
                setError(''); setStatus(''); setConfirm('run');
              }} />
            </>)}
          </HStack>
        </>}
      </VStack>
    </Dialog>}
  </>;
}
