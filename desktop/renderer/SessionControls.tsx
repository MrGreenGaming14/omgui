// Copyright (c) Meta Platforms, Inc. and affiliates.

import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Popover} from '@astryxdesign/core/Popover';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type ComponentProps, type SVGProps} from 'react';
import type {SessionControlSelection, SessionControlState, SessionLaunchChoices} from '../shared/sessionControls';
import {hasOmpModelChoice, isOmpModelId, missingOmpDefault} from './draftModel';
import './sessionControls.css';

const emptyChoice = '\0';
const resetChoice = '\0reset-model';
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

function ControlGlyph({children, ...props}: SVGProps<SVGSVGElement>) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2"
    strokeLinecap="round" strokeLinejoin="round" {...props}>{children}</svg>;
}

function ModelGlyph(props: SVGProps<SVGSVGElement>) {
  return <ControlGlyph {...props}>
    <path d="M10 3.5Q10.8 11.2 17.5 12Q10.8 12.8 10 20.5Q9.2 12.8 2.5 12Q9.2 11.2 10 3.5zM19 2.5v4m-2-2h4m-1.5 12.5v3M18 18.5h3" />
  </ControlGlyph>;
}

// Git fork glyph: lucide-static v0.468.0 (ISC).
function RoleGlyph(props: SVGProps<SVGSVGElement>) {
  return <ControlGlyph {...props}>
    <circle cx="12" cy="18" r="3" />
    <circle cx="6" cy="6" r="3" />
    <circle cx="18" cy="6" r="3" />
    <path d="M18 9v2c0 .6-.4 1-1 1H7c-.6 0-1-.4-1-1V9M12 12v3" />
  </ControlGlyph>;
}

function PermissionGlyph(props: SVGProps<SVGSVGElement>) {
  return <ControlGlyph {...props}>
    <path d="M12 21.5s7.5-3.2 7.5-9.5V5.5L12 2.5 4.5 5.5V12c0 6.3 7.5 9.5 7.5 9.5z" />
  </ControlGlyph>;
}

type PickerProps = Pick<ComponentProps<typeof Selector>, 'options' | 'isDisabled' | 'hasSearch'> & {
  value: string;
  onChange: (value: string) => void;
};

function ControlPicker({label, icon, inheritedLabel, ...props}: PickerProps & {
  label: string;
  icon: typeof ModelGlyph;
  inheritedLabel?: string;
}) {
  return <Selector {...props} label={label} isLabelHidden size="sm" variant="ghost" placement="above"
    containerClassName="session-control-picker" controlClassName="session-control-trigger" startIcon={icon}
    renderValue={props.value === emptyChoice && inheritedLabel
      ? () => <Text as="span" type="inherit" className="session-control-value" maxLines={1}>{inheritedLabel}</Text>
      : undefined} />;
}

function modelDisplayName(id: string, models: SessionControlState['models']) {
  const name = models.find(model => model.id === id)?.name;
  if (name && name !== id) return name;
  return (id.slice(id.lastIndexOf('/') + 1) || id).replace(/[-_]+/g, ' ')
    .replace(/^gpt\s+(?=\d)/i, 'GPT-').replace(/^gpt\b/i, 'GPT').replace(/\b[a-z]/g, letter => letter.toUpperCase());
}

function ModelEntry({label, model, isOmp, disabled, onSet, onReset}: {
  label: string;
  model: string | null | undefined;
  isOmp: boolean;
  disabled: boolean;
  onSet: (model: string) => void;
  onReset?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [modelId, setModelId] = useState('');
  const input = modelId.trim();
  const canSet = !!input && input.length <= 256 && (!isOmp || isOmpModelId(input));
  return (
    <Popover label="Set model" placement="above" width="min(22rem, calc(100vw - var(--spacing-8)))" isOpen={open} isEnabled={!disabled}
      onOpenChange={setOpen} content={
        <VStack as="form" gap={2} onSubmit={event => {
          event.preventDefault();
          if (disabled || !canSet) return;
          setOpen(false);
          setModelId('');
          onSet(input);
        }}>
          <TextInput label="Model ID" htmlName="model" placeholder={model || (isOmp ? 'provider/model' : 'Model ID')}
            size="sm" value={modelId} isDisabled={disabled} hasAutoFocus autoComplete="off" hasSpellCheck={false}
            onChange={setModelId} />
          <HStack hAlign="end">
            {onReset && <Button type="button" label="Undo change" variant="ghost" size="sm"
              onClick={() => { setOpen(false); setModelId(''); onReset(); }} />}
            <Button type="submit" label="Set model" variant="secondary" size="sm" isDisabled={disabled || !canSet} />
          </HStack>
        </VStack>
      }>
      {trigger => <Button {...trigger} label={`Model: ${label}`} variant="ghost" size="sm" isDisabled={disabled}
        className="session-control-trigger" icon={<Icon icon={ModelGlyph} color="secondary" />}
        endContent={<Icon icon="chevronDown" size="xsm" color="secondary" />}>{label}</Button>}
    </Popover>
  );
}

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
  const [loading, setLoading] = useState(true);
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
  const inheritedModel = state.model && isDraft && !role ? options.find(option => option.value === state.model)?.label ?? state.model : undefined;
  const modelDefault = inheritedModel ? `Harness default (${inheritedModel})` : isDraft && role ? `From role ${role}` : 'Harness default';
  if (isDraft || !model) options.unshift({value: emptyChoice, label: modelDefault, description: undefined});
  const roles = state.roles.map(name => ({value: name, label: name}));
  if (role && !state.roles.includes(role)) roles.unshift({value: role, label: role});
  roles.unshift({value: emptyChoice, label: 'No role'});
  const permissions = state.permissions.map(id => permissionOption(id, state.harness));
  if (permission && !state.permissions.includes(permission)) permissions.unshift(permissionOption(permission, state.harness));
  const inheritedPermission = isDraft && state.permission ? permissionLabel(state.permission) : undefined;
  const permissionDefault = inheritedPermission ? `Harness default (${inheritedPermission})` : 'Harness default';
  if (isDraft || !permission) permissions.unshift({value: emptyChoice, label: permissionDefault, description: ''});
  const disabled = changing || loading;
  const hasModels = options.length > (isDraft || !model ? 1 : 0);
  const showRole = roles.length > 1 || state.harness === 'omp';
  const manualModel = state.modelUnavailable && !state.bound;
  const resetModel = session && state.modelPending ? () => void applySelection(session, {kind: 'resetModel'}) : undefined;
  if (resetModel && !manualModel) options.push({value: resetChoice, label: 'Undo change', description: undefined});
  const showModel = hasModels || !!state.modelUnavailable || !!resetModel;
  const showPermissions = !!state.delegatedAccess || state.permissions.length > 0;
  const effectiveModel = model ?? (isDraft && !role ? state.model : null);
  return (
    <VStack gap={1} className="session-controls" role="group" aria-label="Session controls" aria-busy={disabled}>
      {(showModel || showRole || showPermissions) && <HStack gap={1} vAlign="center" className="session-controls-fields">
        {manualModel ? <ModelEntry model={effectiveModel} isOmp={state.harness === 'omp'} disabled={disabled}
          label={effectiveModel ? modelDisplayName(effectiveModel, state.models) : needsModel ? 'Choose model' : modelDefault}
          onSet={value => void change('model', value)} onReset={resetModel} />
          : showModel && <ControlPicker label="Model" icon={ModelGlyph} hasSearch={options.length > 8}
            value={model ?? emptyChoice} options={options} inheritedLabel={inheritedModel} isDisabled={disabled || (!hasModels && !resetModel)}
            onChange={value => value === resetChoice ? resetModel?.() : void change('model', value ?? undefined)} />}
        {showRole && <ControlPicker label="Role" icon={RoleGlyph} value={role ?? emptyChoice} options={roles}
          isDisabled={disabled || roles.length < 2} onChange={value => {
            if (isDraft || (value && value !== emptyChoice)) void change('role', value ?? undefined);
            else if (model) void change('model', model);
          }} />}
        {state.delegatedAccess ? (
          <HStack gap={1} vAlign="center" className="session-control-delegated">
            <Icon icon={PermissionGlyph} size="sm" color="secondary" />
            <Text type="supporting" color="secondary" maxLines={1}>Permissions: {ceilingLabels[state.delegatedAccess] ?? state.delegatedAccess} (delegated)</Text>
          </HStack>
        ) : showPermissions && <ControlPicker label="Permissions" icon={PermissionGlyph} options={permissions}
          inheritedLabel={inheritedPermission} value={permission ?? emptyChoice} isDisabled={disabled}
          onChange={value => void change('permission', value ?? undefined)} />}
      </HStack>}
      <VStack role="status" gap={1} className="session-controls-message">
        {actionMessage && <Text type="supporting" data-error={actionMessage.error}>{actionMessage.text}</Text>}
      </VStack>
      {needsModel && <HStack gap={1} wrap="wrap">
        <Button label="Use a project’s model settings…" variant="ghost" size="sm"
          isDisabled={!chooseProjectModel || loading} onClick={chooseProjectModel} />
      </HStack>}
    </VStack>
  );
}
