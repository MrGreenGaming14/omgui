// Copyright (c) Meta Platforms, Inc. and affiliates.

import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Popover} from '@astryxdesign/core/Popover';
import {Selector, SelectorOption} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ComponentProps} from 'react';
import {createPortal} from 'react-dom';
import type {SessionChatMode, SessionControlSelection, SessionControlState, SessionLaunchChoices} from '../shared/sessionControls';
import {ComposerIcon} from '../../../ui/ComposerIcons';
import {isOmpModelId, ompDraftReadiness} from './draftModel';
import {modelErrorText} from './modelError';
import {controlChanges} from './controlChanges';
import {buildModelControlPlan} from './modelIdentity';
import {modelMark} from './ModelMarks';
import {createCatalogWatches, mergeSessionCatalog, type CatalogWatches} from './sessionCatalog';
import {useSessionChanges} from '../../sessions/renderer/api';
import {MobileModelSheet} from './MobileModelSheet';
import {useMobileWeb} from '../../../ui/responsive';
import './sessionControls.css';

const emptyChoice = '\0';
const resetChoice = '\0reset-model';
let catalogWatches: CatalogWatches | undefined;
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

type ModelTarget = {session: string | null; harness: string; project: string | null};
type ModelChoice = {kind: 'model' | 'role'; value: string};

export async function applyModelChoice(target: ModelTarget, choice: ModelChoice): Promise<string | undefined> {
  if (target.session) return controlChanges.apply(target.session, choice);
  setDraftModel(target, choice);
}

function setDraftModel({harness, project}: Pick<ModelTarget, 'harness' | 'project'>,
  {kind, value, effort}: {kind: ModelChoice['kind']; value?: string; effort?: string}) {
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
  'always-ask-cached': ['Ask and remember', 'Asks before file reads and writes; Allow for this session remembers the approved file, folder, target or tool'],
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
const codexPermissionCopy: Record<string, [string, string]> = {
  'read-only': ['Read only', 'Codex needs approval to write files'],
  ask: ['Ask', 'Ask before running commands outside the trusted set'],
  auto: ['Auto', 'Allow workspace edits and ask when broader access is needed'],
  full: ['Full access', 'Edit files and run commands without a sandbox or approval'],
};
const codexRestart = 'Close the session to change the Codex preset, then resume.';
const ceilingLabels: Record<string, string> = {'read-only': 'Read-only', ask: 'Ask', edits: 'Edits', full: 'Full'};

type PickerProps = Pick<ComponentProps<typeof Selector>,
  'options' | 'isDisabled' | 'disabledMessage' | 'hasSearch' | 'renderOption' | 'renderValue' | 'onKeyDownCapture' | 'isDefaultOpen' | 'ref'> & {
  value: string;
  onChange: (value: string) => void;
};

function ControlPicker({label, icon, inheritedLabel, renderValue, ...props}: PickerProps & {
  label: string;
  icon?: ComponentProps<typeof Selector>['startIcon'];
  inheritedLabel?: string;
}) {
  const mobile = useMobileWeb();
  return <Selector {...props} label={label} isLabelHidden size="sm" variant="ghost" placement="above"
    presentation={mobile ? 'adaptive' : undefined}
    containerClassName="session-control-picker" controlClassName="session-control-trigger" startIcon={icon}
    renderValue={props.value === emptyChoice && inheritedLabel
      ? () => <Text as="span" type="inherit" className="session-control-value" maxLines={1}>{inheritedLabel}</Text>
      : renderValue} />;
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
        className="session-control-trigger" icon={<ComposerIcon name="model" />}
        endContent={<ComposerIcon name="down" />}>{label}</Button>}
    </Popover>
  );
}

function permissionOption(id: string, harness: string, isDraft: boolean) {
  const copy = (harness === 'codex' ? codexPermissionCopy : permissionCopy)[id];
  const label = copy?.[0] ?? (harness === 'codex' ? 'Unverified' : id);
  let description = copy?.[1];
  if (harness === 'omp' && id === 'yolo') {
    const applies = isDraft ? 'For this new chat only.' : 'For this chat only, from your next message.';
    description = `${description}. ${applies} The default for other existing and future OMP chats is unchanged.`;
  } else if (harness === 'antigravity' && id === 'auto') {
    description = 'Antigravity’s most permissive mode; tools can run without asking';
  }
  return {value: id, label, description};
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
  disabled: boolean;
  select: (kind: ControlKind, value: string, modelEffort?: string) => Promise<boolean>;
}

export interface SessionControlsProps {
  session: string | null;
  harness: string | null;
  project?: string | null;
  workspaceRevision?: number;
  onControlAccess?: (access: ComposerControlAccess | undefined) => void;
  onModelReady: (ready: boolean) => void;
  resume?: () => Promise<boolean>;
  resuming: boolean;
  sending: boolean;
  settingsHost: HTMLElement;
  feedbackHost: HTMLElement;
}

export function SessionControls(props: SessionControlsProps) {
  const {session, harness, project} = props;
  if (session?.startsWith('peer:') || (!session && !harness)) return null;
  return <Controls key={JSON.stringify([session, harness, session ? null : project, props.workspaceRevision])} {...props} />;
}

function Controls({session, harness, project = null, workspaceRevision, onControlAccess, onModelReady,
  resume, resuming, sending, settingsHost, feedbackHost}: SessionControlsProps) {
  const subscribeSession = useSessionChanges();
  const mobile = useMobileWeb();
  const draft = useSyncExternalStore(subscribe, () => harness && !session ? sessionLaunchChoices(harness, project) : undefined);
  const [state, setState] = useState<SessionControlState>();
  const [readError, setReadError] = useState<string>();
  const [openingModel, setOpeningModel] = useState(false);
  const catalogFailed = Boolean(readError);
  const [watchError, setWatchError] = useState('');
  const [actionMessage, setActionMessage] = useState<{text: string; error: boolean}>();
  const [changing, setChanging] = useState(false);
  const [confirmFull, setConfirmFull] = useState(false);
  const [loading, setLoading] = useState(true);
  const mutating = useRef(false);
  const epoch = useRef(0);
  const refreshControls = useRef<(catalog: boolean) => Promise<void>>(undefined);
  const lastRead = useRef<SessionControlState>(undefined);
  useLayoutEffect(() => {
    if (!session) return;
    return controlChanges.watch(session, (active, catalog) => {
      mutating.current = active;
      setChanging(active);
      if (active) {
        epoch.current++;
        setActionMessage(undefined);
      } else void refreshControls.current?.(catalog);
    });
  }, [session]);
  const isOmp = (harness ?? state?.harness) === 'omp';
  const waiting = loading && (!isOmp || !state);
  const readiness = !session ? ompDraftReadiness(harness, state, draft, loading, catalogFailed)
    : {ready: false, needsModel: false};
  const needsModel = readiness.needsModel;
  const ready = readiness.ready;
  useLayoutEffect(() => {
    if (session || harness !== 'omp') return;
    onModelReady(ready);
    return () => onModelReady(false);
  }, [session, harness, ready, onModelReady]);

  useEffect(() => {
    let disposed = false;
    let active = false;
    let settled = false;
    let catalogBound = lastRead.current?.bound;
    let pending: boolean | undefined;

    async function read(catalog: boolean) {
      if (disposed) return;
      if (active || mutating.current) {
        pending ||= catalog;
        return;
      }
      catalog ||= pending || !lastRead.current;
      pending = undefined;
      active = true;
      const started = epoch.current;
      if (catalog) setLoading(true);
      try {
        let next = await window.omgui.sessionControls(session, harness, catalog, session ? null : project);
        if (disposed || started !== epoch.current || pending) return;
        const previous = lastRead.current;
        if (catalog) catalogBound = next.bound;
        else if (catalogBound !== next.bound || (previous && next.bound && previous.model !== next.model &&
            !previous.models.some(model => model.id === next.model))) pending = true;
        if (!catalog && previous && previous.bound === next.bound && previous.model === next.model && previous.role === next.role &&
            previous.effort === next.effort && previous.mode === next.mode && previous.planUnavailable === next.planUnavailable &&
            previous.permission === next.permission && previous.delegatedAccess === next.delegatedAccess &&
            previous.modelPending === next.modelPending && previous.permissionOnResume === next.permissionOnResume) return;
        if (catalog && next.harness === 'omp' && (next.modelUnavailable || next.rolesUnavailable)) {
          next = {...next,
            modelUnavailable: next.modelUnavailable && modelErrorText(next.modelUnavailable),
            rolesUnavailable: next.rolesUnavailable && modelErrorText(next.rolesUnavailable)};
        }
        const value = mergeSessionCatalog(previous, next, catalog, !session);
        lastRead.current = value;
        setState(value);
        if (catalog) {
          const unavailable = (next.bound || !session ? next.modelUnavailable : null) || next.rolesUnavailable;
          setReadError(unavailable && (session || next.harness === 'omp')
            ? `Could not refresh model choices. ${unavailable}` : undefined);
        }
      } catch (error) {
        if (!disposed && started === epoch.current && catalog && !pending) {
          setOpeningModel(false);
          setReadError(`Could not load session controls. ${isOmp ? modelErrorText(error) : errorText(error)}`);
        }
      } finally {
        if (!disposed) {
          active = false;
          if (catalog) settled = true;
          if (catalog && pending !== true) setLoading(false);
          if (pending !== undefined && !mutating.current) {
            const next = pending;
            pending = undefined;
            void read(next);
          }
        }
      }
    }
    const refresh = () => void read(!session);
    const focusRefresh = () => {
      if (!settled || active || mutating.current) return;
      void read(true);
    };
    refreshControls.current = read;
    const catalogWatch = isOmp
      ? (catalogWatches ??= createCatalogWatches(async folder => window.omgui.modelsSettingsStamp(folder)))(session, project)
      : undefined;
    const unwatchCatalog = catalogWatch?.(settingsHost.ownerDocument, error => {
      setWatchError(error);
      void read(true);
    });
    if (!isOmp) void read(true);
    const unwatch = session ? subscribeSession(refresh, session) : undefined;
    if (!session) window.addEventListener('focus', focusRefresh);
    return () => {
      disposed = true;
      unwatch?.();
      unwatchCatalog?.();
      if (!session) window.removeEventListener('focus', focusRefresh);
      refreshControls.current = undefined;
    };
  }, [subscribeSession, session, harness, project, workspaceRevision, isOmp, settingsHost]);

  const isDraft = session === null;
  const lockedPreset = !isDraft && state?.harness === 'codex' && state.bound;
  const model = isDraft ? draft?.model : state?.model;
  const role = (isDraft ? draft?.role : state?.role) ?? null;
  const roleModel = isDraft && role && state && Object.hasOwn(state.roleModels, role) ? state.roleModels[role] : undefined;
  const effectiveModel = (isDraft && role ? roleModel?.model : model ?? state?.model) ?? null;
  const mode = (isDraft ? draft?.mode : state?.mode) ?? state?.mode ?? 'normal';
  const planUnavailable = state?.planUnavailable ?? (isDraft && state?.planRequiresAsk &&
    (draft?.permission ?? state.permission) !== 'always-ask' ? 'Choose Ask first access to use Plan mode' : null);
  const efforts = state?.effortSupported && effectiveModel && (isDraft ? state.harness === 'omp' : state.bound)
    ? state.models.find(row => row.id === effectiveModel)?.efforts ?? noEfforts : noEfforts;
  const shownEffort = isDraft ? draft?.effort ?? (role ? roleModel?.effort : effectiveModel === state?.model ? state?.effort : undefined) : state?.effort;
  const effort = shownEffort && efforts.includes(shownEffort) ? shownEffort : null;
  const disabled = changing || waiting || resuming;
  const missingModelError = needsModel && !loading && !catalogFailed
    ? 'Choose a listed model, or fix the default model in omp and retry.'
    : undefined;
  const controlsError = readError || missingModelError || watchError;
  const resumeForModel = session && !state?.bound && state?.modelUnavailable ? resume : undefined;
  const waitingForModel = Boolean(resumeForModel) || (openingModel && (loading || resuming));

  useEffect(() => {
    if (openingModel && !waitingForModel) setOpeningModel(false);
  }, [openingModel, waitingForModel]);

  async function openModel() {
    if (!resumeForModel || openingModel) return;
    setOpeningModel(true);
    if (await resumeForModel()) await refreshControls.current?.(true);
    else setOpeningModel(false);
  }

  const applySelection = useCallback(async (id: string, selection: SessionControlSelection) => {
    if (mutating.current) return false;
    try {
      const warning = await controlChanges.apply(id, selection);
      if (warning) setActionMessage({text: warning, error: false});
      return true;
    } catch (error) {
      setActionMessage({text: isOmp ? modelErrorText(error) : errorText(error), error: true});
      return false;
    }
  }, [isOmp]);

  const commitChange = useCallback(async (kind: ControlKind, value = emptyChoice, modelEffort?: string) => {
    if (disabled) return false;
    if (kind === 'permission' && (lockedPreset || state?.delegatedAccess)) return false;
    if (kind === 'effort' && value !== emptyChoice && !efforts.includes(value)) return false;
    if (kind === 'mode' && (value !== 'normal' && value !== 'plan' || value === 'plan' && planUnavailable)) return false;
    if (!session) {
      if (!harness) return false;
      if (kind === 'model' || kind === 'role') {
        if (modelEffort !== undefined && !state?.models.some(row => row.id === value && row.efforts.includes(modelEffort))) return false;
        setDraftModel({harness, project}, {kind, value: value === emptyChoice ? undefined : value, effort: modelEffort});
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
        if (kind === 'effort' && !next.model && !next.role && effectiveModel) next.model = effectiveModel;
      }
      setDraftChoices(key, next);
      return true;
    }
    if (kind === 'mode') return applySelection(session, {kind, value: value as SessionChatMode});
    return value !== emptyChoice && applySelection(session, {kind, value});
  }, [session, harness, project, disabled, lockedPreset, efforts, effectiveModel, planUnavailable, mode, state, applySelection]);

  const change = useCallback(async (kind: ControlKind, value = emptyChoice, modelEffort?: string) => {
    if (kind === 'permission' && state?.harness === 'codex' && value === 'full') {
      if (!disabled && !lockedPreset && !state.delegatedAccess) setConfirmFull(true);
      return false;
    }
    return commitChange(kind, value, modelEffort);
  }, [state, disabled, lockedPreset, commitChange]);

  const controlAccess = useMemo((): ComposerControlAccess | undefined => state && ({
    session, project, state, model: effectiveModel, role, effort, efforts, disabled, select: change,
  }), [session, project, state, effectiveModel, role, effort, efforts, disabled, change]);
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
  const permissionList = useMemo(() => {
    if (!state) return;
    const permission = isDraft ? draft?.permission : state.permission;
    const optionFor = (id: string) => permissionOption(id, state.harness, isDraft);
    const permissions = state.permissions.map(optionFor);
    const inheritedPermission = isDraft && state.permission
      ? permissions.find(option => option.value === state.permission)?.label ?? optionFor(state.permission).label
      : undefined;
    const permissionDefault = lockedPreset ? 'Unverified' : inheritedPermission ? `Harness default (${inheritedPermission})` : 'Harness default';
    if (permission && !state.permissions.includes(permission)) permissions.unshift(optionFor(permission));
    if (isDraft || !permission) permissions.unshift({
      value: emptyChoice, label: permissionDefault,
      description: state.harness === 'omp'
        ? 'The saved OMP default applies to existing and future OMP chats without a chat-specific choice.'
        : '',
    });
    return {permission, inheritedPermission, permissions};
  }, [state, draft?.permission, isDraft, lockedPreset]);

  const resetModel = session && state?.modelPending ? () => void applySelection(session, {kind: 'resetModel'}) : undefined;
  const showModel = Boolean(state && modelControls && (modelControls.plan.hasModels || state.modelUnavailable || resetModel));
  const showPermissions = Boolean(state && (state.delegatedAccess || lockedPreset || state.permissions.length > 0));

  const modelControl = state && modelControls ? (
    waitingForModel ? (
      <Button label={`Model: ${modelControls.plan.manualLabel}`} variant="ghost" size="sm" aria-haspopup={mobile ? 'dialog' : 'listbox'}
        className="session-control-trigger" icon={<ComposerIcon name="model" />} endContent={<ComposerIcon name="down" />}
        isDisabled={disabled || sending || loading} isLoading={openingModel} onClick={() => void openModel()}>
        {modelControls.plan.manualLabel}
      </Button>
    ) : modelControls.plan.manualModel ? (
      <ModelEntry key="model" model={modelControls.plan.effectiveModel}
        isOmp={state.harness === 'omp'} disabled={disabled} label={modelControls.plan.manualLabel}
        onSet={value => void change('model', value)} onReset={resetModel} />
    ) : showModel ? (
      <ControlPicker key="model" label="Model" icon={<ComposerIcon name="model" />} hasSearch={modelControls.plan.hasSearch}
        isDefaultOpen={openingModel} ref={openingModel ? trigger => trigger?.focus({preventScroll: true}) : undefined}
        value={model ?? emptyChoice} options={modelControls.options}
        inheritedLabel={isDraft && role ? modelControls.plan.manualLabel
          : modelControls.plan.inheritedModel ?? (needsModel ? 'Choose model' : undefined)}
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

  const modeControl = state && (
    <ControlPicker key="mode" label="Chat mode" value={mode}
      options={[
        {value: 'normal', label: 'Normal', description: 'Use the selected tool permissions.'},
        ...(!planUnavailable || mode === 'plan' ? [{value: 'plan', label: 'Plan', description: state.planRequiresAsk
          ? 'Plan before making changes. Ask first access is required.'
          : 'Use the harness’s planning mode before making changes.'}] : []),
      ]}
      isDisabled={disabled || Boolean(planUnavailable && (mode !== 'plan' || !state.bound || state.delegatedAccess))}
      disabledMessage={planUnavailable ?? undefined}
      onChange={value => void change('mode', value)} />
  );
  const savedEffort = !isDraft && state?.effortSupported && !state.bound && state.effort !== 'off' ? state.effort : null;
  const effortOptions = (savedEffort ? [savedEffort] : efforts).map(value => ({value, label: effortLabel(value)}));
  if (efforts.length && !effort) effortOptions.unshift({value: emptyChoice, label: 'Default'});
  const effortControl = effortOptions.length > 0 && (
    <ControlPicker key="effort" label="Effort" icon={<ComposerIcon name="effort" />} value={savedEffort ?? effort ?? emptyChoice}
      options={effortOptions} isDisabled={disabled || Boolean(savedEffort)}
      disabledMessage={savedEffort ? 'Resume the session to change effort' : undefined} onChange={value => void change('effort', value)} />
  );

  const mobileModelSheet = mobile && state && modelControls && !waitingForModel && !modelControls.plan.manualModel && (showModel || effortOptions.length > 0) ? (() => {
    const {plan} = modelControls;
    const modelValue = model ?? emptyChoice;
    const inheritedLabel = isDraft && role ? plan.manualLabel : plan.inheritedModel ?? (needsModel ? 'Choose model' : undefined);
    const effortValue = savedEffort ?? effort ?? emptyChoice;
    return <MobileModelSheet key="model-sheet" isDefaultOpen={openingModel}
      modelLabel={showModel ? modelValue === emptyChoice && inheritedLabel ? inheritedLabel : plan.displayLabels.get(modelValue) ?? modelValue : null}
      effortLabel={effortOptions.length > 0 ? effortOptions.find(option => option.value === effortValue)?.label ?? 'Default' : null}
      models={showModel ? plan.options : []}
      hasSearch={showModel && plan.hasSearch} model={modelValue} feedback={actionMessage}
      onModel={value => value === resetChoice ? resetModel?.() : void change('model', value)}
      efforts={effortOptions} effort={effortValue} onEffort={value => void change('effort', value)}
      effortNote={savedEffort ? 'Resume the session to change effort' : undefined}
      isDisabled={disabled || (showModel && !plan.hasModels && !resetModel)} isEffortDisabled={disabled || Boolean(savedEffort)} />;
  })() : undefined;

  const permissionsControl = state && modelControls ? (
    state.delegatedAccess ? (
      <HStack key="permissions" gap={1} vAlign="center" className="session-control-delegated">
        <ComposerIcon name="shield" />
        <Text type="supporting" color="secondary" maxLines={1}>Permissions: {ceilingLabels[state.delegatedAccess] ?? state.delegatedAccess} (delegated)</Text>
      </HStack>
    ) : showPermissions && permissionList ? (
      <ControlPicker key="permissions" label="Permissions" icon={<ComposerIcon name="shield" />} options={permissionList.permissions}
        inheritedLabel={permissionList.inheritedPermission} value={permissionList.permission ?? emptyChoice}
        isDisabled={disabled || lockedPreset} disabledMessage={lockedPreset ? codexRestart : undefined}
        renderOption={state.harness === 'omp' ? option => <SelectorOption label={option.label ?? option.value}
          description={option.description && <Text as="span" type="inherit" textWrap="wrap">{option.description}</Text>} /> : undefined}
        onKeyDownCapture={state.harness === 'omp' ? event => {
          if (event.currentTarget.getAttribute('aria-expanded') === 'false' && event.key.length === 1 &&
              event.key !== ' ' && !event.altKey && !event.ctrlKey && !event.metaKey) {
            event.preventDefault();
            event.stopPropagation();
          }
        } : undefined}
        onChange={value => void change('permission', value ?? undefined)} />
    ) : null
  ) : null;

  return (
    <VStack gap={1} className="session-controls" role="group" aria-label="Session controls" aria-busy={disabled}>
      {state && createPortal(
        <HStack gap={1} vAlign="center" wrap="wrap" className="session-controls-fields" aria-busy={disabled}>
          {mobile && permissionsControl}
          {modeControl}
          {!mobile && permissionsControl}
        </HStack>, settingsHost)}
      {confirmFull && <Dialog aria-label="Allow Full access for Codex?" isOpen purpose="info" width="min(90vw, 28rem)"
        onOpenChange={setConfirmFull}>
        <VStack gap={3}>
          <DialogHeader title="Allow Full access for Codex?" />
          <Text as="p">Codex can edit files outside the workspace and run commands without a sandbox or your approval.
            Only allow this if you trust the project and its instructions.</Text>
          <HStack gap={2} hAlign="end">
            <Button label="Cancel" variant="ghost" onClick={() => setConfirmFull(false)} />
            <Button label="Allow Full access" isDisabled={disabled || lockedPreset} onClick={() => {
              setConfirmFull(false);
              void commitChange('permission', 'full');
            }} />
          </HStack>
        </VStack>
      </Dialog>}
      <HStack key="fields" gap={3} vAlign="center" wrap="wrap" className="session-controls-fields">
        {mobileModelSheet ?? <>{modelControl}{effortControl}</>}
      </HStack>
      {controlsError && createPortal(
        <HStack gap={2} vAlign="center" wrap="wrap" className="session-controls-error">
          <Text role="status" type="supporting" wordBreak="break-word">{controlsError}</Text>
          <Button label="Retry session controls" size="sm" variant="ghost" isLoading={loading}
            isDisabled={changing || resuming} onClick={() => { void refreshControls.current?.(true); }} />
        </HStack>, feedbackHost)}
      {createPortal(
        <VStack role="status" gap={1} className="session-controls-message">
          {actionMessage && <Text type="supporting" data-error={actionMessage.error}>{actionMessage.text}</Text>}
        </VStack>, feedbackHost)}
    </VStack>
  );
}
