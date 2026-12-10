// Copyright (c) Meta Platforms, Inc. and affiliates.

import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore} from 'react';
import type {SessionControlSelection, SessionControlState, SessionLaunchChoices} from '../shared/sessionControls';
import {hasOmpModelChoice, isOmpModelId, missingOmpDefault} from './draftModel';
import './sessionControls.css';

const emptyChoice = '\0';
const draftChoices = new Map<string, SessionLaunchChoices>();
const draftListeners = new Set<() => void>();
const subscribe = (callback: () => void) => {
  draftListeners.add(callback);
  return () => { draftListeners.delete(callback); };
};

export function sessionLaunchChoices(harness: string): SessionLaunchChoices | undefined {
  return draftChoices.get(harness);
}

export function clearSessionLaunchChoices(harness: string, consumed: SessionLaunchChoices | undefined) {
  if (consumed && draftChoices.get(harness) === consumed) setDraftChoices(harness, {});
}

function setDraftChoices(harness: string, next: SessionLaunchChoices) {
  if (Object.keys(next).length === 0) draftChoices.delete(harness);
  else draftChoices.set(harness, next);
  for (const listener of draftListeners) listener();
}

const permissionCopy: Record<string, [string, string]> = {
  'always-ask': ['Ask first', 'Reads run; edits and commands ask'],
  'always-ask-cached': ['Ask and remember', 'Asks before file reads and writes, and remembers answers'],
  write: ['Auto-edit', 'Reads and edits run; commands ask'],
  yolo: ['Full access', 'Tools can run without asking'],
  default: ['Ask when needed', 'Ask before tools that require approval'],
  plan: ['Plan', 'Review a plan before edits'],
  dontAsk: ['Approved tools only', 'Deny tools outside the allow rules'],
  acceptEdits: ['Accept edits', 'Allow file edits while keeping other permission rules'],
  'accept-edits': ['Accept edits', 'Allow edits; commands still ask'],
  bypassPermissions: ['Bypass permissions', 'Run tools without interactive approval'],
  auto: ['Automatic', "Let Claude's classifier review tool calls"],
};
const ceilingLabels: Record<string, string> = {'read-only': 'Read-only', ask: 'Ask', edits: 'Edits', full: 'Full'};

function permissionLabel(id: string) { return permissionCopy[id]?.[0] ?? id; }
function permissionOption(id: string, harness: string) {
  const description = harness === 'antigravity' && id === 'auto'
    ? 'Antigravity’s most permissive mode; tools can run without asking'
    : permissionCopy[id]?.[1];
  return {value: id, label: permissionLabel(id), description};
}

function errorText(error: unknown) { return error instanceof Error ? error.message : String(error); }

interface ControlsProps {
  session: string | null;
  harness: string | null;
  onModelReady: (ready: boolean) => void;
  chooseProjectModel?: () => void;
}

export function SessionControls(props: ControlsProps) {
  const {session, harness} = props;
  if (!session && !harness) return null;
  return <Controls key={`${session ?? ''}:${harness ?? ''}`} {...props} />;
}

function Controls({session, harness, onModelReady, chooseProjectModel}: ControlsProps) {
  const draft = useSyncExternalStore(subscribe, () => harness ? sessionLaunchChoices(harness) : undefined);
  const [state, setState] = useState<SessionControlState>();
  const [readError, setReadError] = useState('');
  const [actionMessage, setActionMessage] = useState<{text: string; error: boolean}>();
  const [changing, setChanging] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [modelId, setModelId] = useState('');
  const [loading, setLoading] = useState(true);
  const [optionsOpen, setOptionsOpen] = useState(false);
  const mutating = useRef(false);
  const epoch = useRef(0);
  const current = useRef<SessionControlState>(undefined);
  const missingDefault = !session && missingOmpDefault(harness, state?.modelUnavailable);
  const needsModel = missingDefault && !hasOmpModelChoice(draft);
  const ready = !loading && !needsModel;
  useLayoutEffect(() => {
    if (session || harness !== 'omp') return;
    onModelReady(ready);
    return () => onModelReady(false);
  }, [session, harness, ready, onModelReady]);

  useEffect(() => {
    let disposed = false;
    let activeRequest = false;
    async function read(catalog: boolean) {
      if (activeRequest || mutating.current) return;
      activeRequest = true;
      const started = epoch.current;
      if (catalog) setLoading(true);
      try {
        const next = await window.omgui.sessionControls(session, harness, catalog);
        if (disposed || started !== epoch.current) return;
        const previous = current.current;
        if (!catalog && previous && previous.bound === next.bound && previous.model === next.model && previous.role === next.role &&
            previous.permission === next.permission && previous.delegatedAccess === next.delegatedAccess &&
            previous.modelPending === next.modelPending && previous.permissionOnResume === next.permissionOnResume) return;
        const value = !catalog && previous ? {...next, models: previous.models, roles: previous.roles,
          modelUnavailable: previous.modelUnavailable, rolesUnavailable: previous.rolesUnavailable} : next;
        current.current = value;
        setState(value);
        setReadError('');
        if (!catalog && previous?.bound !== next.bound) setRefresh(n => n + 1);
      } catch (error) {
        if (!disposed && started === epoch.current && catalog) setReadError(errorText(error));
      } finally {
        activeRequest = false;
        if (!disposed && catalog) setLoading(false);
      }
    }
    void read(true);
    const timer = session ? setInterval(() => {
      if (!document.hidden && current.current) void read(false);
    }, 1_500) : undefined;
    return () => { disposed = true; clearInterval(timer); };
  }, [session, harness, refresh]);

  async function change(kind: Exclude<SessionControlSelection['kind'], 'resetModel'>, value = emptyChoice) {
    if (!session) {
      if (!harness) return;
      const next = {...draftChoices.get(harness)};
      if (value === emptyChoice) delete next[kind];
      else {
        next[kind] = value;
        if (kind === 'model') delete next.role;
        if (kind === 'role') delete next.model;
      }
      setDraftChoices(harness, next);
      return;
    }
    if (value !== emptyChoice) await applySelection(session, {kind, value});
  }

  async function applySelection(id: string, selection: SessionControlSelection) {
    if (mutating.current) return;
    mutating.current = true;
    epoch.current++;
    setChanging(true);
    setActionMessage(undefined);
    try {
      const warning = await window.omgui.sessionControlsSet(id, selection);
      if (warning) setActionMessage({text: warning, error: false});
    } catch (error) {
      setActionMessage({text: errorText(error), error: true});
    } finally {
      mutating.current = false;
      setChanging(false);
      setRefresh(n => n + 1);
    }
  }

  const isDraft = session === null;
  const catalogProblem = readError || (missingDefault
    ? needsModel
      ? 'omp CLI found, but no default model is selected. Set a provider/model ID here, or configure a model in omp and reload choices.'
      : 'Using your session model choice instead of the missing omp default.'
    : state?.modelUnavailable) || state?.rolesUnavailable;
  if (!isDraft) return renderControls();
  return (
    <>
      <Button label={needsModel ? 'Set up model' : 'Session options'} size="sm" variant="ghost" aria-haspopup="dialog"
        icon={<Icon icon={catalogProblem ? 'warning' : 'wrench'} size="sm" />}
        isLoading={loading && !state} onClick={() => setOptionsOpen(true)} />
      {optionsOpen && (
        <Dialog isOpen onOpenChange={setOptionsOpen} width="min(90vw, 26rem)">
          <DialogHeader title="Session options" onOpenChange={setOptionsOpen} />
          <VStack paddingBlockStart={3}>{renderControls()}</VStack>
        </Dialog>
      )}
    </>
  );

  function renderControls() {
    if (!state) return readError ? (
      <VStack gap={2} hAlign="start" className="session-controls">
        <Text role="status" type="supporting" wordBreak="break-word">{readError}</Text>
        <Button label="Retry session controls" size="sm" variant="ghost" isLoading={loading}
          onClick={() => setRefresh(n => n + 1)} />
      </VStack>
    ) : null;

    const model = isDraft ? draft?.model : state.model;
    const role = isDraft ? draft?.role : state.role;
    const permission = isDraft ? draft?.permission : state.permission;
    const options = state.models.map(({id, name}) => ({value: id, label: name || id, description: name && name !== id ? id : undefined}));
    if (model && !options.some(option => option.value === model)) options.unshift({value: model, label: model, description: undefined});
    const modelDefault = state.model && isDraft && !role ? `Harness default (${state.model})` : isDraft && role ? `From role ${role}` : 'Harness default';
    if (isDraft || !model) options.unshift({value: emptyChoice, label: modelDefault, description: undefined});
    const roles = state.roles.map(name => ({value: name, label: name}));
    if (role && !state.roles.includes(role)) roles.unshift({value: role, label: role});
    roles.unshift({value: emptyChoice, label: 'No role'});
    const permissions = state.permissions.map(id => permissionOption(id, state.harness));
    const permissionDefault = state.permission && isDraft ? `Harness default (${permissionLabel(state.permission)})` : 'Harness default';
    if (isDraft || !permission) permissions.unshift({value: emptyChoice, label: permissionDefault, description: ''});
    const disabled = changing || loading;
    const modelInput = modelId.trim();
    const canSetModel = !!modelInput && modelInput.length <= 256 && (state.harness !== 'omp' || isOmpModelId(modelInput));
    const hasModels = options.length > (isDraft || !model ? 1 : 0);
    const showRole = roles.length > 1 || state.harness === 'omp';
    const Fields = isDraft ? VStack : HStack;
    const variant = isDraft ? 'input' : 'ghost';
    return (
      <VStack gap={1} className="session-controls" role="group" aria-label="Session controls" aria-busy={disabled}>
        <Fields gap={isDraft ? 3 : 1} vAlign={isDraft ? undefined : 'end'} wrap={isDraft ? undefined : 'wrap'}
          className="session-controls-fields">
          {state.modelUnavailable && !state.bound ? <HStack as="form" gap={1} wrap="wrap" vAlign="end" onSubmit={event => {
            event.preventDefault();
            if (!disabled && canSetModel) void change('model', modelInput);
          }}>
            <TextInput label="Model ID" htmlName="model" placeholder={model || (state.harness === 'omp' ? 'provider/model' : 'Model ID')}
              size="sm" value={modelId} isDisabled={disabled} isLabelHidden={!isDraft}
              containerClassName="session-model-id-field" onChange={setModelId} />
            <Button type="submit" label="Set model" variant={isDraft ? 'secondary' : 'ghost'}
              size="sm" isDisabled={disabled || !canSetModel} />
          </HStack> : (hasModels || state.modelUnavailable) && <Selector label="Model" size="sm" variant={variant} hasSearch={options.length > 8}
            value={model ?? emptyChoice} options={options} isDisabled={disabled || !hasModels}
            onChange={value => void change('model', value ?? undefined)} />}
          {showRole && <Selector label="Role" size="sm" variant={variant} value={role ?? emptyChoice} options={roles}
            isDisabled={disabled || roles.length < 2} onChange={value => {
              if (isDraft || (value && value !== emptyChoice)) void change('role', value ?? undefined);
              else if (model) void change('model', model);
            }} />}
          {state.delegatedAccess
            ? <Text type="supporting" color="secondary">Permissions: {ceilingLabels[state.delegatedAccess] ?? state.delegatedAccess} (delegated)</Text>
            : state.permissions.length > 0 && <Selector label="Permissions" size="sm" variant={variant} options={permissions}
              value={permission ?? emptyChoice} isDisabled={disabled} onChange={value => void change('permission', value ?? undefined)} />}
          {session && state.modelPending && <Button label="Cancel pending model change" size="sm" variant="ghost"
            isDisabled={disabled} onClick={() => void applySelection(session, {kind: 'resetModel'})} />}
          {!isDraft && catalogProblem && <Button label="Reload choices" size="sm" variant="ghost" isDisabled={disabled}
            onClick={() => setRefresh(n => n + 1)} />}
        </Fields>
        <VStack role="status" gap={1} className="session-controls-message">
          {actionMessage && <Text type="supporting" data-error={actionMessage.error}>{actionMessage.text}</Text>}
          {(state.modelPending || state.permissionOnResume) && <Text type="supporting" color="secondary">
            {state.modelPending && state.permissionOnResume
              ? 'Model and permissions apply' : state.modelPending ? 'Model choice applies' : 'Permissions apply'} when this session resumes.
          </Text>}
          {catalogProblem && <Text type="supporting" color="secondary">{catalogProblem}</Text>}
          {isDraft && !hasModels && !showRole && !state.permissions.length && !catalogProblem &&
            <Text type="supporting" color="secondary">This harness has no configurable session options.</Text>}
        </VStack>
        {isDraft && catalogProblem && (
          <HStack gap={1} wrap="wrap">
            <Button label="Reload choices" size="sm" variant="ghost" isLoading={loading} onClick={() => setRefresh(n => n + 1)} />
            {needsModel && <Button label="Use a project’s model settings…" variant="ghost" size="sm"
              isDisabled={!chooseProjectModel || loading} onClick={() => { setOptionsOpen(false); chooseProjectModel?.(); }} />}
          </HStack>
        )}
      </VStack>
    );
  }
}
