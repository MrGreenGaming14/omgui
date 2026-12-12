// Copyright (c) Meta Platforms, Inc. and affiliates.

import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Popover} from '@astryxdesign/core/Popover';
import {Selector, SelectorOption} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ComponentProps, type ReactNode, type SVGProps} from 'react';
import type {SessionChatMode, SessionControlSelection, SessionControlState, SessionLaunchChoices} from '../shared/sessionControls';
import {hasOmpModelChoice, isOmpModelId, missingOmpDefault} from './draftModel';
import {buildModelControlPlan} from './modelIdentity';
import {modelMark} from './ModelMarks';
import './sessionControls.css';

const emptyChoice = '\0';
const resetChoice = '\0reset-model';
const fallbackIntervalMs = 4_000;
const draftChoices = new Map<string, SessionLaunchChoices>();
const draftListeners = new Set<() => void>();
const subscribe = (callback: () => void) => {
  draftListeners.add(callback);
  return () => { draftListeners.delete(callback); };
};

const draftKey = (harness: string, project: string | null) => `${harness}\0${project ?? ''}`;

export function sessionLaunchChoices(harness: string, project: string | null = null): SessionLaunchChoices | undefined {
  return draftChoices.get(draftKey(harness, project));
}

export function clearSessionLaunchChoices(harness: string, consumed: SessionLaunchChoices | undefined, project: string | null = null) {
  const key = draftKey(harness, project);
  if (consumed && draftChoices.get(key) === consumed) setDraftChoices(key, {});
}

function setDraftChoices(key: string, next: SessionLaunchChoices) {
  if (Object.keys(next).length === 0) draftChoices.delete(key);
  else draftChoices.set(key, next);
  for (const listener of draftListeners) listener();
}

export function setLaunchModelChoice(harness: string, kind: 'model' | 'role', value?: string, project: string | null = null, effort?: string) {
  const key = draftKey(harness, project);
  const next = {...draftChoices.get(key)};
  if (value === undefined) delete next[kind];
  else {
    next[kind] = value;
    delete next[kind === 'model' ? 'role' : 'model'];
  }
  if (effort === undefined) delete next.effort;
  else next.effort = effort;
  setDraftChoices(key, next);
}

export function effortLabel(value: string): string {
  return value === 'xhigh' ? 'Extra high' : value.charAt(0).toUpperCase() + value.slice(1);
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

type PickerProps = Pick<ComponentProps<typeof Selector>, 'options' | 'isDisabled' | 'hasSearch' | 'renderOption' | 'renderValue'> & {
  value: string;
  onChange: (value: string) => void;
};

function ControlPicker({label, icon, inheritedLabel, renderValue, named, ...props}: PickerProps & {
  label: string;
  icon?: ComponentProps<typeof Selector>['startIcon'];
  named?: boolean;
  inheritedLabel?: string;
}) {
  return <Selector {...props} label={label} isLabelHidden size="sm" variant="ghost" placement="above"
    containerClassName="session-control-picker" controlClassName="session-control-trigger" startIcon={icon}
    renderValue={props.value === emptyChoice && inheritedLabel
      ? () => <Text as="span" type="inherit" className="session-control-value" maxLines={1}>{inheritedLabel}</Text>
      : named ? option => <Text as="span" type="inherit" className="session-control-value" maxLines={1}>
        {label}: {option.label ?? option.value}
      </Text> : renderValue} />;
}

function ModelEntry({label, model, icon, isOmp, disabled, onSet, onReset}: {
  label: string;
  model: string | null | undefined;
  icon: ReactNode;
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
        className="session-control-trigger" icon={icon}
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

type ControlKind = Exclude<SessionControlSelection['kind'], 'resetModel'>;
const noEfforts: readonly string[] = [];

export interface ComposerControlAccess {
  session: string | null;
  project: string | null;
  state: SessionControlState;
  model: string | null;
  role: string | null;
  effort: string | null;
  efforts: readonly string[];
  effortUnavailable: string | null;
  disabled: boolean;
  select: (kind: ControlKind, value: string, modelEffort?: string) => Promise<boolean>;
}

interface ControlsProps {
  session: string | null;
  harness: string | null;
  project?: string | null;
  workspaceRevision?: number;
  onControlAccess?: (access: ComposerControlAccess | undefined) => void;
  onModelReady: (ready: boolean) => void;
  chooseProjectModel?: () => void;
  voiceTrigger?: ReactNode;
}

export function SessionControls(props: ControlsProps) {
  const {session, harness, project} = props;
  if (session?.startsWith('peer:') || (!session && !harness)) return null;
  return <Controls key={JSON.stringify([session, harness, session ? null : project])} {...props} />;
}

function Controls({session, harness, project = null, workspaceRevision, onControlAccess, onModelReady, chooseProjectModel, voiceTrigger}: ControlsProps) {
  const draft = useSyncExternalStore(subscribe, () => harness && !session ? sessionLaunchChoices(harness, project) : undefined);
  const [state, setState] = useState<SessionControlState>();
  const [readError, setReadError] = useState('');
  const [actionMessage, setActionMessage] = useState<{text: string; error: boolean}>();
  const [changing, setChanging] = useState(false);
  const [loading, setLoading] = useState(true);
  const mutating = useRef(false);
  const epoch = useRef(0);
  const refreshControls = useRef<(catalog: boolean) => Promise<void>>(undefined);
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
    let current: SessionControlState | undefined;
    let catalogBound: boolean | undefined;
    let pending: boolean | undefined;
    let fallback: ReturnType<typeof setInterval> | undefined;

    async function read(catalog: boolean) {
      if (disposed || mutating.current) return;
      if (activeRequest) {
        pending ||= catalog;
        return;
      }
      catalog ||= !current;
      activeRequest = true;
      const started = epoch.current;
      if (catalog) setLoading(true);
      try {
        const next = await window.omgui.sessionControls(session, harness, catalog, session ? null : project);
        if (disposed || started !== epoch.current) return;
        const previous = current;
        if (catalog) catalogBound = next.bound;
        else if (catalogBound !== next.bound || (previous && next.bound && previous.model !== next.model &&
            !previous.models.some(model => model.id === next.model))) pending = true;
        if (!catalog && previous && previous.bound === next.bound && previous.model === next.model && previous.role === next.role &&
            previous.effort === next.effort && previous.mode === next.mode && previous.planUnavailable === next.planUnavailable &&
            previous.permission === next.permission && previous.delegatedAccess === next.delegatedAccess &&
            previous.modelPending === next.modelPending && previous.permissionOnResume === next.permissionOnResume) return;
        const value = !catalog && previous ? {...next, models: previous.models, roles: previous.roles, roleModels: previous.roleModels,
          modelUnavailable: previous.modelUnavailable, rolesUnavailable: previous.rolesUnavailable} : next;
        current = value;
        setState(value);
        setReadError('');
      } catch (error) {
        if (!disposed && started === epoch.current && catalog) setReadError(errorText(error));
      } finally {
        activeRequest = false;
        if (!disposed && catalog) setLoading(false);
        const queued = pending;
        pending = undefined;
        if (queued !== undefined) void read(queued);
      }
    }
    const refresh = () => void read(!session);
    refreshControls.current = read;
    void read(true);
    const unwatch = session ? window.omgui.watchSessionChanges(changes => {
      if (disposed) return;
      if (!changes) {
        fallback ??= setInterval(() => {
          if (!document.hidden) refresh();
        }, fallbackIntervalMs);
        return;
      }
      const recovered = fallback !== undefined;
      clearInterval(fallback);
      fallback = undefined;
      // Text-only edits cannot change model, role or permission controls.
      const changed = changes.changed.includes(session) && !changes.deltas?.some(delta => delta.session === session);
      if (recovered || changes.resync || changed || changes.removed.includes(session)) refresh();
    }) : undefined;
    window.addEventListener('focus', refresh);
    return () => {
      disposed = true;
      unwatch?.();
      clearInterval(fallback);
      window.removeEventListener('focus', refresh);
      refreshControls.current = undefined;
    };
  }, [session, harness, project, workspaceRevision]);

  const isDraft = session === null;
  const model = isDraft ? draft?.model : state?.model;
  const role = (isDraft ? draft?.role : state?.role) ?? null;
  const roleModel = isDraft && role && state && Object.hasOwn(state.roleModels, role) ? state.roleModels[role] : undefined;
  const effectiveModel = (isDraft && role ? roleModel?.model : model ?? state?.model) ?? null;
  const mode = (isDraft ? draft?.mode : state?.mode) ?? state?.mode ?? 'normal';
  const planUnavailable = state?.planUnavailable ?? (isDraft && state?.planRequiresAsk &&
    (draft?.permission ?? state.permission) !== 'always-ask' ? 'Choose Ask first access to use Plan mode' : null);
  const supportedEfforts = effectiveModel ? state?.models.find(row => row.id === effectiveModel)?.efforts ?? noEfforts : noEfforts;
  const effortUnavailable = !state ? null
    : !state.effortSupported ? 'This harness does not offer effort selection.'
    : (!isDraft && !state.bound) || (isDraft && state.harness !== 'omp') ? 'Start or resume the session to change effort.'
    : !effectiveModel ? 'Choose a model to see its effort levels.'
    : !supportedEfforts.length ? 'The selected model does not report adjustable effort levels.'
    : null;
  const efforts = effortUnavailable ? noEfforts : supportedEfforts;
  const shownEffort = isDraft ? draft?.effort ?? (role ? roleModel?.effort : effectiveModel === state?.model ? state?.effort : undefined) : state?.effort;
  const effort = shownEffort && efforts.includes(shownEffort) ? shownEffort : null;
  const disabled = changing || loading;

  const applySelection = useCallback(async (id: string, selection: SessionControlSelection) => {
    if (mutating.current) return false;
    mutating.current = true;
    epoch.current++;
    setChanging(true);
    setActionMessage(undefined);
    try {
      const warning = await window.omgui.sessionControlsSet(id, selection);
      if (warning) setActionMessage({text: warning, error: false});
      return true;
    } catch (error) {
      setActionMessage({text: errorText(error), error: true});
      return false;
    } finally {
      mutating.current = false;
      setChanging(false);
      void refreshControls.current?.(selection.kind !== 'effort' && selection.kind !== 'mode');
    }
  }, []);

  const change = useCallback(async (kind: ControlKind, value = emptyChoice, modelEffort?: string) => {
    if (disabled) return false;
    if (kind === 'effort' && value !== emptyChoice && !efforts.includes(value)) return false;
    if (kind === 'mode' && (value !== 'normal' && value !== 'plan' || value === 'plan' && planUnavailable)) return false;
    if (!session) {
      if (!harness) return false;
      if (kind === 'model' || kind === 'role') {
        if (modelEffort !== undefined && !state?.models.some(row => row.id === value && row.efforts.includes(modelEffort))) return false;
        setLaunchModelChoice(harness, kind, value === emptyChoice ? undefined : value, project, modelEffort);
        return true;
      }
      if (kind === 'permission' && state?.planRequiresAsk && mode === 'plan' &&
          (value === emptyChoice ? state.permission : value) !== 'always-ask') {
        setActionMessage({text: 'Switch to Normal chat mode before changing to these permissions.', error: true});
        return false;
      }
      setActionMessage(undefined);
      const key = draftKey(harness, project);
      const next = {...draftChoices.get(key)};
      if (kind === 'mode') next.mode = value as SessionChatMode;
      else if (value === emptyChoice) delete next[kind];
      else {
        next[kind] = value;
        // An explicit effort belongs to this concrete model, not whatever a later
        // folder's harness default happens to be.
        if (kind === 'effort' && !next.model && !next.role && effectiveModel) next.model = effectiveModel;
      }
      setDraftChoices(key, next);
      return true;
    }
    if (kind === 'mode') return applySelection(session, {kind, value: value as SessionChatMode});
    return value !== emptyChoice && applySelection(session, {kind, value});
  }, [session, harness, project, disabled, efforts, effectiveModel, planUnavailable, mode, state, applySelection]);

  const controlAccess = useMemo((): ComposerControlAccess | undefined => state && ({
    session, project, state, model: effectiveModel, role, effort, efforts, effortUnavailable, disabled, select: change,
  }), [session, project, state, effectiveModel, role, effort, efforts, effortUnavailable, disabled, change]);
  useLayoutEffect(() => { onControlAccess?.(controlAccess); }, [controlAccess, onControlAccess]);
  useLayoutEffect(() => () => { onControlAccess?.(undefined); }, [onControlAccess]);
  const hasReset = Boolean(session && state?.modelPending);
  const modelControls = useMemo(() => {
    if (!state) return;
    const plan = buildModelControlPlan({state, draft, isDraft, needsModel, hasReset, emptyChoice, resetChoice});
    const options: ComponentProps<typeof Selector>['options'] = plan.options.map(option => ({
      value: option.value,
      label: plan.hasSearch ? option.searchLabel : option.displayLabel,
      description: option.description,
      icon: option.isAction ? undefined : modelMark(option.brand),
    }));
    return {plan, options};
  }, [state, draft, isDraft, needsModel, hasReset]);
  const roleDescription = 'Chooses a model and effort. Does not restrict tools; use Chat mode to plan.';
  const permissionList = useMemo(() => {
    if (!state) return;
    const permission = isDraft ? draft?.permission : state.permission;
    const inheritedPermission = isDraft && state.permission ? permissionLabel(state.permission) : undefined;
    const permissionDefault = inheritedPermission ? `Harness default (${inheritedPermission})` : 'Harness default';
    const permissions = state.permissions.map(id => permissionOption(id, state.harness));
    if (permission && !state.permissions.includes(permission)) permissions.unshift(permissionOption(permission, state.harness));
    if (isDraft || !permission) permissions.unshift({value: emptyChoice, label: permissionDefault, description: ''});
    return {permission, inheritedPermission, permissions};
  }, [state, draft?.permission, isDraft]);

  const resetModel = session && state?.modelPending ? () => void applySelection(session, {kind: 'resetModel'}) : undefined;
  const roles = state ? state.roles.map(name => ({value: name, label: name, description: roleDescription})) : [];
  if (state && role && !state.roles.includes(role)) roles.unshift({value: role, label: role, description: roleDescription});
  if (state) roles.unshift({value: emptyChoice, label: 'No role', description: 'Choose the model directly.'});
  const showRole = Boolean(state && (roles.length > 1 || state.harness === 'omp'));
  const showModel = Boolean(state && modelControls && (modelControls.plan.hasModels || state.modelUnavailable || resetModel));
  const showPermissions = Boolean(state && (state.delegatedAccess || state.permissions.length > 0));

  const modelControl = state && modelControls ? (
    modelControls.plan.manualModel ? (
      <ModelEntry key="model" model={modelControls.plan.effectiveModel} icon={modelMark(modelControls.plan.activeBrand)}
        isOmp={state.harness === 'omp'} disabled={disabled} label={modelControls.plan.manualLabel}
        onSet={value => void change('model', value)} onReset={resetModel} />
    ) : showModel ? (
      <ControlPicker key="model" label="Model" icon={modelMark(modelControls.plan.activeBrand)} hasSearch={modelControls.plan.hasSearch}
        value={model ?? emptyChoice} options={modelControls.options} inheritedLabel={modelControls.plan.inheritedModel}
        isDisabled={disabled || (!modelControls.plan.hasModels && !resetModel)}
        renderOption={option => <SelectorOption icon={option.icon}
          label={modelControls.plan.displayLabels.get(option.value) ?? option.label ?? option.value}
          description={option.description} />}
        renderValue={option => <Text as="span" type="inherit" className="session-control-value" maxLines={1}>
          {modelControls.plan.displayLabels.get(option.value) ?? option.label ?? option.value}
        </Text>}
        onChange={value => value === resetChoice ? resetModel?.() : void change('model', value ?? undefined)} />
    ) : null
  ) : null;

  const roleControl = state && showRole ? (
    <ControlPicker key="role" label="Model role" named icon={RoleGlyph} value={role ?? emptyChoice} options={roles}
      isDisabled={disabled || roles.length < 2} onChange={value => {
        if (isDraft || (value && value !== emptyChoice)) void change('role', value ?? undefined);
        else if (model) void change('model', model);
      }} />
  ) : null;

  const modeControl = state && (
    <ControlPicker key="mode" label="Chat mode" named value={mode}
      options={[
        {value: 'normal', label: 'Normal', description: 'Use the selected tool permissions.'},
        ...(!planUnavailable || mode === 'plan' ? [{value: 'plan', label: 'Plan', description: state.planRequiresAsk
          ? 'Plan before making changes. Ask first access is required.'
          : 'Use the harness’s planning mode before making changes.'}] : []),
      ]}
      isDisabled={disabled || Boolean(planUnavailable && (mode !== 'plan' || !state.bound || state.delegatedAccess))}
      onChange={value => void change('mode', value)} />
  );
  const effortOptions = efforts.map(value => ({value, label: effortLabel(value)}));
  if (!effort) effortOptions.unshift({value: emptyChoice, label: 'Default'});
  const effortControl = state && !effortUnavailable && (
    <ControlPicker key="effort" label="Effort" named value={effort ?? emptyChoice} options={effortOptions}
      isDisabled={disabled} onChange={value => void change('effort', value)} />
  );

  const permissionsControl = state && modelControls ? (
    state.delegatedAccess ? (
      <HStack key="permissions" gap={1} vAlign="center" className="session-control-delegated">
        <Icon icon={PermissionGlyph} size="sm" color="secondary" />
        <Text type="supporting" color="secondary" maxLines={1}>Permissions: {ceilingLabels[state.delegatedAccess] ?? state.delegatedAccess} (delegated)</Text>
      </HStack>
    ) : showPermissions && permissionList ? (
      <ControlPicker key="permissions" label="Permissions" icon={PermissionGlyph} options={permissionList.permissions}
        inheritedLabel={permissionList.inheritedPermission} value={permissionList.permission ?? emptyChoice} isDisabled={disabled}
        onChange={value => void change('permission', value ?? undefined)} />
    ) : null
  ) : null;

  return (
    <VStack gap={1} className="session-controls" role="group" aria-label="Session controls" aria-busy={disabled}>
      <HStack key="fields" gap={1} vAlign="center" className="session-controls-fields">
        {modelControl}
        {roleControl}
        {modeControl}
        {effortControl}
        <HStack key="permissions-voice" gap={1} vAlign="center" wrap="nowrap" className="session-control-permissions-voice">
          {permissionsControl}
          <Fragment key="voice">{voiceTrigger}</Fragment>
        </HStack>
      </HStack>
      {readError && !state && (
        <VStack key="read-error" gap={2} hAlign="start" className="session-controls-error">
          <Text role="status" type="supporting" wordBreak="break-word">{readError}</Text>
          <Button label="Retry session controls" size="sm" variant="ghost" isLoading={loading}
            onClick={() => { void refreshControls.current?.(true); }} />
        </VStack>
      )}
      <VStack key="message" role="status" gap={1} className="session-controls-message">
        {actionMessage && <Text type="supporting" data-error={actionMessage.error}>{actionMessage.text}</Text>}
        {state?.effortSupported && effortUnavailable && <Text type="supporting">Effort: {effortUnavailable}</Text>}
        {planUnavailable && <Text type="supporting">Plan mode: {planUnavailable}.</Text>}
      </VStack>
      {state && modelControls && needsModel && (
        <HStack key="needs-model" gap={1} wrap="wrap" className="session-controls-needs-model">
          <Button label="Use a project’s model settings…" variant="ghost" size="sm"
            isDisabled={!chooseProjectModel || loading} onClick={chooseProjectModel} />
        </HStack>
      )}
    </VStack>
  );
}
