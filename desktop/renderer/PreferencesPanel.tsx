import {useCallback, useEffect, useId, useRef, useState, type FormEvent, type ReactNode} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {VStack} from '@astryxdesign/core/Layout';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Switch} from '@astryxdesign/core/Switch';
import {Heading, Text} from '@astryxdesign/core/Text';
import {AccountsPanel} from './AccountsPanel';
import {AgentDefinitionsScreen} from './AgentDefinitionsScreen';
import {ThemeAppearance} from './ThemeAppearance';
import {ToolsPanel} from './ToolsPanel';
import {CHAT_LINE_LENGTH_MAX, CHAT_LINE_LENGTH_MIN, MAX_RULE_BYTES, parseInteropLimit, type BusySendMode, type DocumentKey, type DocumentRow,
  type DocumentTab, type InteropLimits, type ModelRole, type PreferencesDocument, type PreferencesProject,
  type PreferencesSettings, type Selectors, type SettingEdit} from '../shared/preferences';
import './preferences.css';

const utf8 = new TextEncoder();
let preferencesRevision = 0;
let chosenProject: PreferencesProject | null = null;

const busyMessageModeChanged = 'omgui-busy-message-mode-changed';
const preferencesChanged = 'omgui-preferences-changed';

function applyPreferences(settings: PreferencesSettings) {
  const {reduceMotion, chatLineLength, busyMessageMode} = settings;
  preferencesRevision++;
  const root = document.documentElement;
  if (reduceMotion === null) delete root.dataset.omguiReduceMotion;
  else root.dataset.omguiReduceMotion = String(reduceMotion);
  if (chatLineLength === null) root.style.removeProperty('--omgui-chat-width');
  else root.style.setProperty('--omgui-chat-width', `${chatLineLength}ch`);
  window.dispatchEvent(new CustomEvent(busyMessageModeChanged, {detail: busyMessageMode}));
  window.dispatchEvent(new CustomEvent(preferencesChanged, {detail: settings}));
}

export function useDesktopPreferences() {
  const [busyMessageMode, setBusyMessageMode] = useState<BusySendMode>('queue');
  useEffect(() => {
    let active = true;
    const refresh = () => {
      const revision = ++preferencesRevision;
      void window.omgui.preferencesSettings().then(settings => {
        if (active && revision === preferencesRevision) applyPreferences(settings);
      }, () => {
        // A failed read leaves preferences unchanged. The Settings panel shows the error.
      });
    };
    const changeMode = (event: Event) => setBusyMessageMode((event as CustomEvent<BusySendMode>).detail);
    window.addEventListener(busyMessageModeChanged, changeMode);
    refresh();
    window.addEventListener('focus', refresh);
    return () => {
      active = false;
      window.removeEventListener('focus', refresh);
      window.removeEventListener(busyMessageModeChanged, changeMode);
    };
  }, []);
  return busyMessageMode;
}

function useResource<T>(load: () => Promise<T>) {
  const [value, setValue] = useState<T>();
  const [error, setError] = useState<string>();
  const [attempt, setAttempt] = useState(0);
  const reload = useCallback(() => setAttempt(n => n + 1), []);
  useEffect(() => {
    let active = true;
    setError(undefined);
    void load().then(data => {
      if (active) setValue(data);
    }, cause => {
      if (active) setError(String(cause));
    });
    return () => { active = false; };
  }, [attempt, load]);
  return {value, setValue, error, reload};
}

function LoadState({error, reload}: {error?: string; reload: () => void}) {
  if (!error) return <p role="status">Loading…</p>;
  return <><p className="preferences-error" role="alert">{error}</p><Button label="Retry" size="sm" onClick={reload} /></>;
}

function Actions({children}: {children: ReactNode}) {
  return <div className="preferences-actions">{children}</div>;
}

function Notice({message, error}: {message?: string; error?: string}) {
  return <>{error && <p className="preferences-error" role="alert">{error}</p>}{message && <p role="status">{message}</p>}</>;
}

const names: Record<DocumentTab, string> = {rules: 'Rules', agents: 'Agents', skills: 'Skills'};
const descriptions: Record<DocumentTab, string> = {
  rules: 'Edit instruction files and rules used by omp and supported harnesses. Which files are loaded depends on the harness.',
  agents: 'Agent definitions available in omp’s global and project agents folders.',
  skills: 'Skills available in omp’s global and project skills folders.',
};
const scopeName: Record<DocumentKey['scope'], string> = {global: 'All projects', project: 'This project'};

function RuleEditor({document, documentKey, path, project, onSaved, onBack}: {
  document: PreferencesDocument; documentKey: DocumentKey; path: string; project: string | null;
  onSaved: (document: PreferencesDocument) => void; onBack: () => void;
}) {
  // DOM textareas normalize newlines. Compare like with like; native preserves CRLF on disk.
  const original = document.text.replace(/\r\n?/g, '\n');
  const [text, setText] = useState(original);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [notice, setNotice] = useState<string>();
  const dirty = text !== original;
  const tooLarge = text.length > MAX_RULE_BYTES || utf8.encode(text).length > MAX_RULE_BYTES;
  const canSave = !busy && !tooLarge && dirty && (document.revision !== null || !!text.trim());

  async function edit(next: string | null) {
    if (busy) return;
    setBusy(true);
    setError(undefined);
    setNotice(undefined);
    try {
      const saved = await window.omgui.preferencesEditRule(project, {key: documentKey, revision: document.revision, text: next});
      if (saved) {
        onSaved(saved);
        setText(saved.text.replace(/\r\n?/g, '\n'));
        setNotice(next === null ? 'Rule deleted.' : 'Rule saved.');
      }
    } catch (cause) {
      setError(String(cause));
    } finally {
      setBusy(false);
    }
  }

  return <form className="preferences-fields" onSubmit={event => {event.preventDefault(); if (canSave) void edit(text);}}>
    <Text type="supporting" className="preferences-path">{path}</Text>
    <label>Rule Markdown
      <textarea autoFocus spellCheck={false} className="preferences-code" value={text} disabled={busy}
        onChange={event => setText(event.currentTarget.value)} />
    </label>
    <Notice error={tooLarge ? 'Rule text must be at most 256 KiB.' : error} message={notice} />
    <Actions>
      <Button type="submit" variant="primary" label="Save rule" isDisabled={!canSave} />
      {document.revision && <Button type="button" variant="secondary" label="Delete rule" isDisabled={busy || dirty} onClick={() => void edit(null)} />}
      {dirty && <Button type="button" variant="ghost" label="Discard changes" isDisabled={busy} onClick={() => setText(original)} />}
      <Button type="button" variant="ghost" label="Back to rules" isDisabled={busy || dirty} onClick={onBack} />
    </Actions>
  </form>;
}

function OpenDocument({selection, project, onChanged, onBack}: {
  selection: DocumentRow; project: string | null; onChanged: () => void; onBack: () => void;
}) {
  const {key, path} = selection;
  const fetch = useCallback(() => window.omgui.preferencesReadDocument(project, key), [project, key]);
  const {value, setValue, error, reload} = useResource(fetch);
  const editable = key.kind === 'rules' || key.kind === 'instructions';
  return <>
    <Heading level={3}>{key.name}</Heading>
    {!value ? <><LoadState error={error} reload={reload} /><Button size="sm" label="Back to documents" onClick={onBack} /></>
      : editable ? <RuleEditor document={value} documentKey={key} path={path} project={project} onBack={onBack}
          onSaved={saved => {setValue(saved); onChanged();}} />
      : <>
        <Text type="supporting" className="preferences-path">{path}</Text>
        {value.revision === null ? <p>This document no longer exists.</p> : <pre className="preferences-code">{value.text}</pre>}
        <Button size="sm" label="Back to documents" onClick={onBack} />
      </>}
  </>;
}

function NewRule({project, onSelect, onBack}: {
  project: PreferencesProject | null; onSelect: (row: DocumentRow) => void; onBack: () => void;
}) {
  const [name, setName] = useState('');
  const [scope, setScope] = useState<DocumentKey['scope']>(project ? 'project' : 'global');
  const valid = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/.test(name);
  function open(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!valid) return;
    const filename = `${name}.md`;
    const prefix = scope === 'global' ? '~/.omp/agent/rules' : '.omp/rules';
    onSelect({key: {kind: 'rules', scope, name: filename}, path: `${prefix}/${filename}`, exists: false});
  }
  return <form onSubmit={open} className="preferences-fields">
    <label>Rule name<input autoFocus autoComplete="off" value={name} maxLength={64}
      onChange={event => setName(event.currentTarget.value)} /></label>
    <label>Scope<select value={scope} onChange={event => setScope(event.currentTarget.value === 'project' ? 'project' : 'global')}>
      <option value="global">All projects</option>
      {project && <option value="project">This project</option>}
    </select></label>
    <Actions><Button type="submit" variant="primary" label="Edit rule" isDisabled={!valid} />
      <Button label="Cancel" variant="ghost" onClick={onBack} /></Actions>
  </form>;
}

function DocumentConfigs({tab}: {tab: DocumentTab}) {
  const [project, setProject] = useState(chosenProject);
  const [picking, setPicking] = useState(false);
  const [pickError, setPickError] = useState<string>();
  const [selection, setSelection] = useState<DocumentRow>();
  const [creating, setCreating] = useState(false);
  const fetch = useCallback(() => window.omgui.preferencesDocuments(project?.token ?? null, tab), [project, tab]);
  const {value, setValue, error, reload} = useResource(fetch);
  async function chooseProject() {
    setPicking(true);
    setPickError(undefined);
    try {
      const next = await window.omgui.preferencesChooseProject();
      if (next) {
        chosenProject = next;
        setValue(undefined);
        setProject(next);
      }
    } catch (cause) {
      setPickError(String(cause));
    } finally {
      setPicking(false);
    }
  }
  const listing = !selection && !creating;
  return <>
    <Heading level={2}>{names[tab]}</Heading>
    <Text type="supporting">{descriptions[tab]}</Text>
    {selection ? <OpenDocument selection={selection} project={project?.token ?? null} onChanged={reload} onBack={() => setSelection(undefined)} />
      : creating ? <NewRule project={project} onSelect={row => {setCreating(false); setSelection(row);}} onBack={() => setCreating(false)} />
      : null}
    {listing && <>
      <Actions>
        {project && <Button variant="ghost" size="sm" label="Show global files only" isDisabled={picking}
          onClick={() => {chosenProject = null; setValue(undefined); setProject(null);}} />}
        <Button variant="secondary" size="sm" label={project ? 'Change project folder…' : 'Choose project folder…'} isDisabled={picking} onClick={() => void chooseProject()} />
        {tab === 'rules' && <Button variant="secondary" size="sm" label="New rule" isDisabled={picking} onClick={() => setCreating(true)} />}
        <Button variant="ghost" size="sm" label="Refresh" isDisabled={picking} onClick={reload} />
      </Actions>
      <Text type="supporting" className="preferences-path">{project?.label ?? 'Choose a folder to include project files.'}</Text>
      <Notice error={pickError} />
      {!value || error ? <LoadState error={error} reload={reload} /> : value.length === 0 ? <p>No {tab} found.</p>
        : <ul className="preferences-list">{value.map(row => <li key={`${row.key.scope}:${row.key.kind}:${row.key.name}`}>
          <div><strong>{row.key.name}</strong><p>{scopeName[row.key.scope]} · {row.path}
            {row.key.name.endsWith('.md.disabled') ? ' · Disabled' : ''}</p></div>
          <Button size="sm" variant="secondary" label={row.exists ? `Open ${row.key.name}` : `Create ${row.key.name}`}
            isDisabled={picking} onClick={() => setSelection(row)} />
        </li>)}</ul>}
    </>}
  </>;
}

const emptySelectors: Selectors = {candidates: [], fallbacks: []};

export function ModelRoles({revision}: {revision?: string} = {}) {
  const fetch = useCallback(() => window.omgui.preferencesModelRoles(), []);
  const {value, setValue, error, reload} = useResource(fetch);
  const [role, setRole] = useState('default');
  const [creating, setCreating] = useState(false);
  const [draft, setDraft] = useState<{candidates: string; fallbacks: string}>();
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string>();
  const [saveError, setSaveError] = useState<string>();
  const selected: ModelRole | undefined = value?.find(item => item.role === role);
  const before = selected ? {candidates: selected.candidates, fallbacks: selected.fallbacks} : emptySelectors;
  const fields = draft ?? {candidates: before.candidates.join(', '), fallbacks: before.fallbacks.join(', ')};
  const loadedRevision = useRef(revision);
  useEffect(() => {
    if (!draft && loadedRevision.current !== revision) {
      loadedRevision.current = revision;
      reload();
    }
  }, [draft, revision, reload]);

  function select(next: string, custom: boolean) {
    setRole(next);
    setCreating(custom);
    setDraft(undefined);
    setNotice(undefined);
    setSaveError(undefined);
  }
  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy || !draft) return;
    const parse = (text: string) => text.split(/[\n,]/).map(part => part.trim()).filter(Boolean);
    setBusy(true);
    setNotice(undefined);
    setSaveError(undefined);
    try {
      const after = {candidates: parse(fields.candidates), fallbacks: parse(fields.fallbacks)};
      await window.omgui.preferencesEditModelRole({role, before, after});
      setValue(current => [...(current ?? []).filter(item => item.role !== role), {role, ...after}]
        .sort((a, b) => a.role.localeCompare(b.role)));
      setNotice('Model role saved.');
      setDraft(undefined);
      setCreating(false);
    } catch (cause) {
      setSaveError(String(cause));
    } finally {
      setBusy(false);
    }
  }
  return <>
    <Heading level={2}>Model roles</Heading>
    <Text type="supporting">Configure ordered model selectors and fallback chains in omp’s global config. An empty field removes that override.</Text>
    {!value || error ? <LoadState error={error} reload={reload} /> : <form className="preferences-fields" onSubmit={save}>
      <label>Role
        {creating ? <input value={role} maxLength={64} autoFocus autoComplete="off" disabled={busy} onChange={e => setRole(e.currentTarget.value)} />
          : <select value={role} disabled={busy} onChange={e => select(e.currentTarget.value, false)}>
            {!selected && <option value={role}>{role}</option>}
            {value.map(item => <option key={item.role} value={item.role}>{item.role}</option>)}
          </select>}
      </label>
      <label>Model selectors<textarea value={fields.candidates} placeholder="provider/model:medium, @smol" disabled={busy}
        onChange={e => setDraft({...fields, candidates: e.currentTarget.value})} /></label>
      <label>Fallback chain<textarea value={fields.fallbacks} placeholder="provider/fallback, @default" disabled={busy}
        onChange={e => setDraft({...fields, fallbacks: e.currentTarget.value})} /></label>
      <Notice error={saveError} message={notice} />
      <Actions>
        <Button type="submit" variant="primary" label="Save model role" isDisabled={busy || !draft || !/^[A-Za-z0-9_-]{1,64}$/.test(role)} />
        <Button type="button" variant="secondary" label={creating ? 'Cancel new role' : 'New role'} isDisabled={busy}
          onClick={() => select(creating ? 'default' : '', !creating)} />
        <Button type="button" variant="ghost" label="Refresh" isDisabled={busy} onClick={() => {setDraft(undefined); reload();}} />
      </Actions>
    </form>}
  </>;
}

function Tools() {
  return <ToolsPanel />;
}

const settingsGroups = [
  {label: 'Application', items: ['General', 'Appearance']},
  {label: 'Connections', items: ['Accounts', 'Interop']},
] as const;
export type SettingsTab = typeof settingsGroups[number]['items'][number];

function useSettingsEditor() {
  const fetch = useCallback(() => window.omgui.preferencesSettings(), []);
  const {value, setValue, error, reload} = useResource(fetch);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string>();
  const [saveError, setSaveError] = useState<string>();

  useEffect(() => {
    const sync = (event: Event) => {
      setValue((event as CustomEvent<PreferencesSettings>).detail);
    };
    window.addEventListener(preferencesChanged, sync);
    return () => window.removeEventListener(preferencesChanged, sync);
  }, [setValue]);

  async function save(edit: SettingEdit, onSaved?: () => void) {
    if (busy) return;
    setBusy(true);
    setNotice(undefined);
    setSaveError(undefined);
    try {
      const saved = await window.omgui.preferencesEditSetting(edit);
      if (saved) {
        setValue(saved);
        applyPreferences(saved);
        setNotice('Setting saved.');
        if (edit.kind === 'defaultHarness') window.dispatchEvent(new Event('omgui-default-harness-changed'));
        onSaved?.();
      }
    } catch (cause) {
      setSaveError(String(cause));
    } finally {
      setBusy(false);
    }
  }

  return {value, error, reload, busy, notice, saveError, save};
}

/** Appearance preferences and live theme controls for both Settings modal and standalone tile. */
export function AppearanceSettings() {
  const {value, error, reload, busy, notice, saveError, save} = useSettingsEditor();
  const [lengthDraft, setLengthDraft] = useState<string>();
  if (!value) {
    return <div className="preferences-panel appearance-settings"><LoadState error={error} reload={reload} /></div>;
  }
  const length = lengthDraft === undefined ? value.chatLineLength?.toString() ?? '' : lengthDraft;
  const lengthValue = length === '' ? null : Number(length);
  const validLength = lengthValue === null || /^\d+$/.test(length) && lengthValue >= CHAT_LINE_LENGTH_MIN && lengthValue <= CHAT_LINE_LENGTH_MAX;

  return <div className="preferences-panel appearance-settings">
    <div className="preferences-content">
      <Heading level={2}>Appearance</Heading>
      <ThemeAppearance />
      <div className="preferences-fields" aria-busy={busy}>
        <label>Reduce motion<select value={value.reduceMotion === null ? 'system' : String(value.reduceMotion)} disabled={busy}
          onChange={event => void save({kind: 'reduceMotion', value: event.currentTarget.value === 'system' ? null : event.currentTarget.value === 'true'})}>
          <option value="system">Follow system</option><option value="true">Always reduce</option><option value="false">Don’t reduce</option>
        </select></label>
        <form className="preferences-fields" onSubmit={event => {
          event.preventDefault();
          if (validLength) void save({kind: 'chatLineLength', value: lengthValue}, () => setLengthDraft(undefined));
        }}>
          <label>Chat line length<input inputMode="numeric" value={length} placeholder="Theme default" disabled={busy}
            onChange={event => setLengthDraft(event.currentTarget.value)} aria-invalid={!validLength} /></label>
          <Text type="supporting">Approximate characters per line ({CHAT_LINE_LENGTH_MIN}–{CHAT_LINE_LENGTH_MAX}). Leave empty for the theme default.</Text>
          <Actions><Button type="submit" size="sm" variant="primary" label="Apply line length" isDisabled={busy || !validLength || lengthValue === value.chatLineLength} />
            <Button type="button" size="sm" variant="ghost" label="Reset line length" isDisabled={busy || lengthValue === null && value.chatLineLength === null}
              onClick={() => void save({kind: 'chatLineLength', value: null}, () => setLengthDraft(undefined))} /></Actions>
        </form>
      </div>
      <Notice message={notice} error={saveError} />
    </div>
  </div>;
}

const interopLimitFields = [
  ['depth', 'Maximum delegation depth'],
  ['children', 'Maximum live delegated children per parent'],
  ['live', 'Maximum live delegated sessions'],
] as const;

type SaveSetting = (edit: SettingEdit, onSaved?: () => void) => Promise<void>;

function InteropControls({value, busy, save}: {
  value: PreferencesSettings; busy: boolean; save: SaveSetting;
}) {
  const [draft, setDraft] = useState<Partial<InteropLimits>>({});
  const limits = {...value.interopLimits, ...draft};
  const depth = parseInteropLimit(limits.depth);
  const children = parseInteropLimit(limits.children);
  const live = parseInteropLimit(limits.live);
  const invalid = depth === null || children === null || live === null;
  const changed = depth !== value.interopLimits.depth || children !== value.interopLimits.children || live !== value.interopLimits.live;
  const disabled = busy || !value.interopEnabled;
  return <>
    <VStack as="section" gap={3} className="preferences-group">
      <Heading level={3}>Delegation</Heading>
      <Switch label="Enable session interop"
        description="Adds tools to new sessions. Turning this off also blocks tool calls from existing sessions."
        value={value.interopEnabled} isDisabled={busy} size="sm" labelPosition="start" labelSpacing="spread" width="100%"
        onChange={checked => void save({kind: 'interopEnabled', value: checked})} />
      <Text as="p" type="supporting">Targets must also enforce the granted access and be available on this device.</Text>
      {value.harnesses.map(harness => (
        <VStack key={harness.id} gap={1} className="preferences-switch-row">
          <Text as="p" type="label">{harness.label}</Text>
          {harness.interopRestriction ? <Text as="p" type="supporting">{harness.interopRestriction}</Text> : <>
            <Switch label={`Inject session tools for ${harness.label}`} value={harness.interopInject === true}
              description={harness.interopInject === null ? 'This harness does not accept app session tools.' : undefined}
              isDisabled={disabled || harness.interopInject === null} size="sm" labelPosition="start" labelSpacing="spread" width="100%"
              onChange={checked => void save({kind: 'interopHarness', harness: harness.id, injection: true, value: checked})} />
            <Switch label={`Allow ${harness.label} as a delegation target`} value={harness.interopTarget === true}
              description={harness.interopTarget === null ? 'This harness cannot enforce delegated access.' : undefined}
              isDisabled={disabled || harness.interopTarget === null} size="sm" labelPosition="start" labelSpacing="spread" width="100%"
              onChange={checked => void save({kind: 'interopHarness', harness: harness.id, injection: false, value: checked})} />
          </>}
        </VStack>
      ))}
    </VStack>
    <VStack as="section" gap={3} className="preferences-group">
      <Heading level={3}>Delegation limits</Heading>
      <Text as="p" type="supporting">
        These limits apply to app-owned delegation, not native omp task workers. Zero blocks new work at that limit.
      </Text>
      <form className="preferences-fields" onSubmit={event => {
        event.preventDefault();
        if (!disabled && changed && depth !== null && children !== null && live !== null) {
          void save({kind: 'interopLimits', value: {depth, children, live}}, () => setDraft({}));
        }
      }}>
        {interopLimitFields.map(([field, label]) => (
          <label key={field}>{label}<input inputMode="numeric" value={limits[field]} disabled={disabled}
            aria-invalid={parseInteropLimit(limits[field]) === null}
            onChange={event => {
              const text = event.currentTarget.value;
              setDraft(current => ({...current, [field]: text}));
            }} /></label>
        ))}
        {invalid && <Text as="p" type="supporting">Each limit must be a non-negative whole number in range.</Text>}
        <Actions><Button type="submit" size="sm" variant="primary" label="Save limits" isDisabled={disabled || invalid || !changed} /></Actions>
      </form>
    </VStack>
  </>;
}

function GeneralOrInteropSettings({tab}: {tab: Exclude<SettingsTab, 'Appearance' | 'Accounts'>}) {
  const {value, error, reload, busy, notice, saveError, save} = useSettingsEditor();
  const defaultHarnessId = useId();
  const defaultHarnessHelpId = useId();
  const busyModeLabelId = useId();
  const busyModeHelpId = useId();
  if (!value) return <LoadState error={error} reload={reload} />;

  const appRuleHarnesses = value.harnesses.filter(
    (harness): harness is typeof harness & {appRules: boolean} => harness.appRules !== null,
  );

  return <>
    <Heading level={2}>{tab}</Heading>
    <Text as="p" type="supporting">
      {tab === 'General'
        ? 'Default harness and message delivery behavior.'
        : 'Cross-harness delegation and app-managed rules.'}
    </Text>
    <VStack gap={3} width="100%" className="preferences-groups" aria-busy={busy}>
      {tab === 'General' ? <>
        <VStack as="section" gap={3} className="preferences-group">
          <Heading level={3}>Sessions</Heading>
          <VStack className="preferences-setting-row">
            <VStack gap={1} className="preferences-setting-copy">
              <label htmlFor={defaultHarnessId}>Default harness</label>
              <Text as="p" id={defaultHarnessHelpId} type="supporting">
                Used when opening the new-session picker if that harness is available.
              </Text>
            </VStack>
            <VStack className="preferences-setting-control">
              <select id={defaultHarnessId} aria-describedby={defaultHarnessHelpId}
                value={value.defaultHarness} disabled={busy}
                onChange={event => void save({kind: 'defaultHarness', value: event.currentTarget.value})}>
                {!value.harnesses.some(h => h.id === value.defaultHarness) &&
                  <option value={value.defaultHarness}>{value.defaultHarness}</option>}
                {value.harnesses.map(h => <option key={h.id} value={h.id}>{h.label}</option>)}
              </select>
            </VStack>
          </VStack>
        </VStack>
        <VStack as="section" gap={3} className="preferences-group">
          <Heading level={3}>Composer</Heading>
          <VStack className="preferences-setting-row">
            <VStack gap={1} className="preferences-setting-copy">
              <Text as="p" id={busyModeLabelId} type="label">Messages while busy</Text>
              <Text as="p" id={busyModeHelpId} type="supporting">
                Queue sends messages in order after the current turn ends. Steer adds a message to the current turn at the next available step, such as after a tool finishes. If Steer is unavailable, the message stays in your draft. Ctrl+Enter uses the other mode for one message.
              </Text>
            </VStack>
            <VStack className="preferences-setting-control">
              <SegmentedControl label="Messages while busy" aria-labelledby={busyModeLabelId}
                aria-describedby={busyModeHelpId} value={value.busyMessageMode} size="sm" isDisabled={busy}
                onChange={mode => {
                  if (mode === 'queue' || mode === 'steer') void save({kind: 'busyMessageMode', value: mode});
                }}>
                <SegmentedControlItem value="queue" label="Queue" />
                <SegmentedControlItem value="steer" label="Steer" />
              </SegmentedControl>
            </VStack>
          </VStack>
        </VStack>
      </> : <>
        <InteropControls value={value} busy={busy} save={save} />
        <VStack as="section" gap={3} className="preferences-group">
          <Heading level={3}>App rules</Heading>
          <Text as="p" type="supporting">Let the app provide rules to harnesses without native rules integration.</Text>
          {appRuleHarnesses.length > 0 && (
            <VStack gap={2} className="preferences-switch-list">
              {appRuleHarnesses.map(harness => (
                <VStack key={harness.id} className="preferences-switch-row">
                  <Switch
                    label={harness.label}
                    value={harness.appRules}
                    isDisabled={busy}
                    size="sm"
                    labelPosition="start"
                    labelSpacing="spread"
                    width="100%"
                    onChange={checked => void save({kind: 'appRules', harness: harness.id, value: checked})}
                  />
                </VStack>
              ))}
            </VStack>
          )}
        </VStack>
      </>}
    </VStack>
    <Notice message={notice} error={saveError} />
  </>;
}

function Settings({tab}: {tab: SettingsTab}) {
  if (tab === 'Appearance') return <AppearanceSettings />;
  if (tab === 'Accounts') return <AccountsPanel />;
  return <GeneralOrInteropSettings tab={tab} />;
}

const configsGroups = [
  {label: 'Models', items: ['Model roles']},
  {label: 'Files', items: ['Rules', 'Agents', 'Skills']},
  {label: 'Integrations', items: ['Tools & MCP']},
] as const;
type ConfigsTab = typeof configsGroups[number]['items'][number];

function NavGroup<T extends string>({label, items, active, onSelect}: {
  label: string; items: readonly T[]; active: T; onSelect: (tab: T) => void;
}) {
  const labelId = useId();
  return (
    <VStack gap={1} role="group" aria-labelledby={labelId} className="preferences-nav-group">
      <Text as="p" id={labelId} type="supporting" color="secondary" className="preferences-nav-label">{label}</Text>
      {items.map(tab => {
        const current = tab === active;
        return (
          <Button
            key={tab}
            label={tab}
            size="sm"
            variant={current ? 'secondary' : 'ghost'}
            className="preferences-nav-item"
            aria-current={current ? 'page' : undefined}
            onClick={() => onSelect(tab)}
          />
        );
      })}
    </VStack>
  );
}

export function PreferencesPanel({page, initialConfig = 'Model roles', initialSettings = 'General'}: {
  page: 'Configs' | 'Settings'; initialConfig?: ConfigsTab; initialSettings?: SettingsTab;
}) {
  const [config, setConfig] = useState<ConfigsTab>(initialConfig);
  const [settings, setSettings] = useState<SettingsTab>(initialSettings);
  const contentRef = useRef<HTMLElement>(null);
  const activeTab = page === 'Settings' ? settings : config;

  useEffect(() => {
    if (contentRef.current) {
      contentRef.current.scrollTop = 0;
      contentRef.current.scrollLeft = 0;
    }
  }, [page, activeTab]);

  return <VStack gap={0} className="preferences-panel preferences-shell">
    <nav className="preferences-nav" aria-label={`${page} sections`}>
      {page === 'Configs'
        ? configsGroups.map(group => <NavGroup<ConfigsTab> key={group.label} label={group.label} items={group.items} active={config} onSelect={setConfig} />)
        : settingsGroups.map(group => <NavGroup<SettingsTab> key={group.label} label={group.label} items={group.items} active={settings} onSelect={setSettings} />)}
    </nav>
    <section ref={contentRef} className="preferences-content" aria-label={activeTab} tabIndex={0}>
      {page === 'Settings' ? <Settings tab={settings} /> : config === 'Model roles' ? <ModelRoles /> : config === 'Tools & MCP' ? <Tools />
        : config === 'Agents' ? <AgentDefinitionsScreen session={null} embedded />
        : <DocumentConfigs key={config} tab={config === 'Rules' ? 'rules' : 'skills'} />}
    </section>
  </VStack>;
}
