import {useSlots} from '../../../app/shared/slots';
import {useDomainResource, type PollTarget} from '../../../ui/useDomainResource';
import {useCallback, useId, useRef, useState, type ComponentType} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Icon} from '@astryxdesign/core/Icon';
import {TextInput} from '@astryxdesign/core/TextInput';
import {Heading, Text} from '@astryxdesign/core/Text';
import {modelErrorText} from '../../session-controls/renderer/api';
import {Feedback, loadCatalog, ResourceStatus, splitSelectors, useApplyModel, type SessionTarget} from './domainScreenControls';
import {ComposerIcon} from '../../../ui/ComposerIcons';
import {PlusIcon} from '../../../ui/SidebarIcons';
import type {CustomProvider, HarnessDefault, ModelOverride, ModelSettings, ModelSettingsChange} from '../shared/domainScreens';

const loadSettings = () => window.omgui.modelsSettings();
const settingsStamp = () => window.omgui.modelsSettingsStamp();

function CurrentSelection({session, screen, error, notice}: {
  session: string; screen: PollTarget; error?: string; notice?: string;
}) {
  const read = useCallback(() => window.omgui.sessionControls(session, 'omp', false), [session]);
  const active = useDomainResource(read, screen);
  const problem = error ?? active.error;
  return <>
    {active.value && <Text type="supporting">Current selection: {active.value.role ? `@${active.value.role}` : active.value.model ?? 'omp default'}</Text>}
    <Feedback error={problem && modelErrorText(problem)} notice={notice} />
  </>;
}

function Catalog({search, setSearch, ...target}: SessionTarget & {
  screen: PollTarget; search: string; setSearch: (value: string) => void;
}) {
  const force = useRef(false);
  const load = useCallback(async () => {
    if (force.current) {
      force.current = false;
      await window.omgui.modelsRefresh();
      window.dispatchEvent(new Event('omgui:modelsRefresh'));
    }
    return loadCatalog();
  }, []);
  const resource = useDomainResource(load, target.screen);
  const refresh = () => {
    force.current = true;
    resource.reload();
  };
  const session = target.harness === 'omp' ? target.session : null;
  const apply = useApplyModel(target);
  const query = search.trim().toLowerCase();
  const terms = query.split(/\s+/);
  const matches = (name: string) => terms.every(term => name.toLowerCase().includes(term));
  const models = resource.value ? query ? resource.value.models.filter(model => matches(`${model.name} ${model.selector} ${model.provider}`)) : resource.value.models : [];
  const roles = resource.value ? query ? resource.value.roles.filter(role => matches(`${role.role} ${role.selector}`)) : resource.value.roles : [];
  const row = (kind: 'role' | 'model', id: string, name: string, selector: string) => <li key={`${kind}:${id}`}>
    {kind === 'role' ? <Icon icon="viewColumns" color="secondary" /> : <ComposerIcon name="model" />}
    <VStack gap={0.5}>
      <Text weight="medium">{name}</Text>
      {name !== selector && <Text type="supporting">{selector}</Text>}
    </VStack>
    <Button label="Use" aria-label={`Use ${kind === 'role' ? '@' : ''}${id}`} size="sm"
      isDisabled={!apply.enabled || apply.busy} onClick={() => void apply.apply(kind, id)} />
  </li>;
  return <>
    <HStack gap={2} vAlign="center" className="models-search">
      <TextInput type="search" label="Search catalog" isLabelHidden placeholder="Search catalog"
        startIcon="search" hasClear width="100%" value={search} onChange={setSearch} />
      <Button label="Refresh catalog" aria-label="Refresh catalog" variant="ghost" size="sm" onClick={refresh}
        icon={<svg width="1em" height="1em" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
          <path d="M21 3v7h-7M21 10a9 9 0 1 0-1 7" />
        </svg>}>Refresh</Button>
    </HStack>
    {!apply.enabled && <Text type="supporting">Choose an omp chat to use a model from this catalog.</Text>}
    {session ? <CurrentSelection key={session} session={session} screen={target.screen} error={apply.error} notice={apply.notice} />
      : <Feedback error={apply.error && modelErrorText(apply.error)} notice={apply.notice} />}
    <ResourceStatus error={resource.error && modelErrorText(resource.error)} reload={refresh} loading={!resource.value} />
    {resource.value && (models.length || roles.length ? <>
      {roles.length > 0 && <VStack gap={1}>
        <Text type="label" color="secondary">Roles · {roles.length}</Text>
        <ul className="preferences-list models-rows" aria-label="Roles">
          {roles.map(role => row('role', role.role, `@${role.role}`, role.selector))}
        </ul>
      </VStack>}
      {models.length > 0 && <VStack gap={1}>
        <Text type="label" color="secondary">Available models · {models.length}</Text>
        <ul className="preferences-list models-rows" aria-label="Available models">
          {models.map(model => row('model', model.selector, model.name || model.selector,
            model.selector === `${model.provider}/${model.name}` ? model.provider : model.selector))}
        </ul>
      </VStack>}
    </> : <VStack gap={2} hAlign="center" paddingBlock={6}>
      <ComposerIcon name="model" />
      <Text weight="medium" role="status">{query ? 'No matching models or roles' : 'No models yet'}</Text>
      {query ? <Button label="Clear search" size="sm" onClick={() => setSearch('')} />
        : <Text type="supporting">Add a provider or sign in through Accounts to get started.</Text>}
    </VStack>)}
  </>;
}

function Overrides({settings, busy, change}: {settings: ModelSettings; busy: boolean; change: EditModel}) {
  const [draft, setDraft] = useState<ModelOverride & {revision: string; existing: boolean}>();
  const selectorsId = useId();
  return <VStack gap={2}>
    <ul className="preferences-list">{settings.overrides.map(item => <li key={item.selector}>
      <Text as="p">{item.selector}</Text>
      <Button label={`Edit ${item.selector}`} size="sm" variant="secondary" isDisabled={busy} onClick={() => setDraft({...item, revision: settings.revision, existing: true})} />
    </li>)}</ul>
    <Button label="Add override" size="sm" variant="secondary" isDisabled={busy}
      onClick={() => setDraft({selector: '', fields: {}, revision: settings.revision, existing: false})} />
    {draft && <form className="preferences-fields" onSubmit={event => {
      event.preventDefault();
      const {selector, fields, revision} = draft;
      void change({kind: 'override', value: {selector, fields}}, revision).then(saved => {if (saved) setDraft(undefined);});
    }}>
      <label>Model selector<input list={selectorsId} value={draft.selector} required disabled={busy || draft.existing} onChange={event => setDraft({...draft, selector: event.currentTarget.value})} /></label>
      <datalist id={selectorsId}>{settings.models.map(model => <option key={model.selector} value={model.selector} />)}</datalist>
      {settings.overrideFields.map(({key, kind}) => {
        const field = draft.fields[key];
        const update = (value?: string | number | boolean) => {
          const fields = {...draft.fields};
          if (value === undefined) delete fields[key];
          else fields[key] = value;
          setDraft({...draft, fields});
        };
        return <label key={key}>{key}{kind === 'flag'
          ? <select value={field === undefined ? '' : String(field)} disabled={busy} onChange={event => update(event.currentTarget.value ? event.currentTarget.value === 'true' : undefined)}>
            <option value="">Default</option><option value="true">On</option><option value="false">Off</option>
          </select>
          : <input type={kind === 'count' ? 'number' : 'text'} min={0} value={typeof field === 'boolean' ? '' : field ?? ''} disabled={busy}
            onChange={event => update(event.currentTarget.value === '' ? undefined : kind === 'count' ? event.currentTarget.valueAsNumber : event.currentTarget.value)} />}</label>;
      })}
      <VStack className="preferences-actions" gap={2}>
        <Button label="Save override" type="submit" isDisabled={busy || !draft.selector.trim()} />
        {draft.existing && <Button label="Remove override" type="button" variant="secondary" isDisabled={busy}
          onClick={() => void change({kind: 'removeOverride', id: draft.selector}, draft.revision).then(saved => {if (saved) setDraft(undefined);})} />}
        <Button label="Cancel" type="button" variant="ghost" isDisabled={busy} onClick={() => setDraft(undefined)} />
      </VStack>
    </form>}
  </VStack>;
}

type EditModel = (change: ModelSettingsChange, revision?: string) => Promise<boolean>;
type Editor = 'new' | CustomProvider;
type SettingsProps = {settings: ModelSettings; busy: boolean; change: EditModel};

function ProviderList({settings, busy, change, edit}: SettingsProps & {edit: (provider: CustomProvider) => void}) {
  const providers = new Map(settings.providers.map(item => [item.id, item]));
  const enabled = (id: string) => {
    const item = providers.get(id);
    return item && <input type="checkbox" checked={item.enabled} aria-label={`Enable ${id}`} disabled={busy}
      onChange={event => void change({kind: 'provider', id, enabled: event.currentTarget.checked})} />;
  };
  const other = settings.providers.filter(item => !settings.customProviders.some(custom => custom.id === item.id));
  return <>
    <VStack gap={1}>
      <Heading level={3}>Custom providers</Heading>
      {settings.customProviders.length === 0 ? <Text type="supporting">Add a provider to connect a local server or another endpoint.</Text>
        : <ul className="preferences-list models-rows">{settings.customProviders.map(item => <li key={item.id}>
          {enabled(item.id)}
          <VStack gap={0.5}>
            <Text weight="medium">{item.id}</Text>
            <Text type="supporting">{item.models.length === 1 ? '1 model' : `${item.models.length} models`} · {item.api || 'Default API'}</Text>
          </VStack>
          <Button label="Edit" aria-label={`Edit ${item.id}`} size="sm" isDisabled={busy} onClick={() => edit(item)} />
        </li>)}</ul>}
    </VStack>
    {other.length > 0 && <VStack gap={1}>
      <Heading level={3}>Other providers</Heading>
      <ul className="preferences-list">{other.map(item => <li key={item.id}>
        <label>{enabled(item.id)} {item.name || item.id}</label>
      </li>)}</ul>
    </VStack>}
  </>;
}

function ProviderEditor({settings, busy, change, editor, error, close}: SettingsProps & {
  editor: Editor; error?: string; close: (cancel?: boolean) => void;
}) {
  const original = editor === 'new' ? undefined : editor;
  const [draft, setDraft] = useState(() => ({
    value: original ?? {id: '', api: 'openai-completions', baseUrl: '', models: [], auth: 'none' as const, apiKeyEnv: ''},
    ids: original?.models.join(', ') ?? '', revision: settings.revision, keyRejected: false,
  }));
  const provider = draft.value;
  const ids = splitSelectors(draft.ids);
  const keepAuth = original && original.auth === provider.auth &&
    (provider.auth !== 'apiKey' || (original.apiKeyEnv ?? '') === (provider.apiKeyEnv ?? ''));
  const duplicate = !original && settings.customProviders.some(item => item.id === provider.id);
  const stale = draft.revision !== settings.revision;
  const current = stale && original && settings.customProviders.find(item => item.id === original.id);
  const canResume = !original ? !duplicate : current && current.baseUrl === original.baseUrl && current.api === original.api &&
    current.auth === original.auth && current.apiKeyEnv === original.apiKeyEnv &&
    current.models.length === original.models.length && current.models.every((id, index) => id === original.models[index]);
  const authWarning = original && (
    !keepAuth && original.apiKeyEnv !== '' ? 'Saving replaces or removes the existing API key setting in models.yml.'
    : keepAuth && original.baseUrl !== provider.baseUrl && provider.auth !== 'none' ? 'Only use a trusted URL. This endpoint will use the existing authentication.'
    : undefined
  );
  return <form className="preferences-fields models-editor" onSubmit={event => {
      event.preventDefault();
      if (duplicate || stale || draft.keyRejected) return;
      const auth = keepAuth ? 'keep' : provider.auth;
      const apiKeyEnv = auth === 'apiKey' ? provider.apiKeyEnv ?? '' : '';
      void change({kind: 'customProvider', value: {...provider, models: ids, auth, apiKeyEnv}}, draft.revision)
        .then(saved => {if (saved) close();});
    }}>
    <VStack gap={3} className="models-fields">
      <label>Provider ID<input value={provider.id} required readOnly={!!original} disabled={busy} maxLength={128}
        placeholder="lab" autoFocus={!original} autoComplete="off" spellCheck={false}
        pattern="(?:[a-zA-Z0-9_.]|-)+" title="Use letters, numbers, dots, underscores or hyphens."
        onChange={event => setDraft({...draft, value: {...provider, id: event.currentTarget.value}})} />
        <Text type="supporting">{original ? 'Used as the prefix for model IDs.' : 'Choose a short, unique name.'}</Text>
      </label>
      <label>API<select value={provider.api} disabled={busy} onChange={event => setDraft({...draft, value: {...provider, api: event.currentTarget.value}})}>
        <option value="">Default</option>
        {provider.api && !settings.apis.includes(provider.api) && <option value={provider.api}>{provider.api}</option>}
        {settings.apis.map(api => <option key={api} value={api}>{api === 'openai-completions' ? 'OpenAI compatible (chat)' : api}</option>)}
      </select></label>
      <label className="models-wide">Base URL<input type="url" value={provider.baseUrl} disabled={busy} placeholder="http://localhost:1234/v1"
        autoFocus={!!original} autoComplete="off" spellCheck={false}
        onChange={event => setDraft({...draft, value: {...provider, baseUrl: event.currentTarget.value}})} /></label>
    </VStack>
    {duplicate && <Feedback error="This provider ID is already in use. Choose another name." />}
    <VStack gap={3} className="models-fields">
      <label>Authentication<select disabled={busy} value={provider.auth}
        onChange={event => setDraft({...draft, keyRejected: false, value: {...provider, auth: event.currentTarget.value as CustomProvider['auth']}})}>
        <option value="none">None</option>
        <option value="apiKey">API key</option>
        <option value="oauth">OAuth</option>
      </select></label>
      {provider.auth === 'apiKey' &&
        <label>API key variable<input disabled={busy} value={provider.apiKeyEnv ?? ''} placeholder="LOCAL_API_KEY"
          required={!keepAuth || (original?.apiKeyEnv === '' && !!draft.ids.trim())} autoComplete="off" spellCheck={false}
          pattern="[A-Z_][A-Z0-9_]*" title="Enter an environment variable name like LOCAL_API_KEY, never a key or a command."
          onChange={event => {
            if (event.currentTarget.validity.patternMismatch) setDraft({...draft, keyRejected: true});
            else setDraft({...draft, keyRejected: false, value: {...provider, apiKeyEnv: event.currentTarget.value}});
          }} />
          <Text type="supporting">{original?.apiKeyEnv === null && original.auth === 'apiKey'
            ? 'Leave blank to keep the existing key.' : 'Environment variable name, not the key itself.'}</Text>
        </label>}
      {provider.auth === 'oauth' && <Text type="supporting">Sign in through Accounts for providers that support OAuth.</Text>}
    </VStack>
      {draft.keyRejected && <Feedback error="Use only uppercase letters, digits and underscores. Start with a letter or underscore." />}
      {authWarning && <Text as="p" role="status">{authWarning}</Text>}
      <label>Model IDs<textarea value={draft.ids} disabled={busy} spellCheck={false} rows={2} placeholder="qwen3-8b, team/model"
        onChange={event => setDraft({...draft, ids: event.currentTarget.value})} />
        <Text type="supporting">Exact IDs from the server, separated by commas or new lines.</Text>
      </label>
      {provider.id && ids.length > 0 && <HStack className="models-preview" gap={2} vAlign="center" wrap="wrap" padding={2}>
        <ComposerIcon name="model" />
        <Text type="supporting">In catalog</Text>
        <Text type="code">{provider.id}/{ids[0]}</Text>
        {ids.length > 1 && <Text type="supporting">+{ids.length - 1} more</Text>}
      </HStack>}
      {stale && (canResume ? <>
        <Text as="p" role="status">Settings changed on disk. Review the endpoint before continuing. Private credentials may have changed.</Text>
        <Button label="Continue draft with latest settings" type="button" size="sm" isDisabled={busy}
          onClick={() => setDraft({...draft, revision: settings.revision})} />
      </> : <Feedback error="This provider changed on disk. Your draft is still here. Copy any changes to keep, then cancel and reopen the form." />)}
      <Feedback error={error} />
      <HStack className="models-actions" gap={2} width="100%" wrap="wrap" vAlign="center" hAlign="between" paddingBlockStart={3}>
        {original && <Button label="Remove provider…" type="button" variant="ghost" size="sm" isDisabled={busy || stale}
          onClick={() => void change({kind: 'removeCustomProvider', id: original.id}, draft.revision).then(saved => {if (saved) close();})} />}
        <HStack gap={2} vAlign="center" wrap="wrap">
          <Button label="Cancel" type="button" variant="ghost" isDisabled={busy} onClick={() => close(true)} />
          <Button label="Save provider" variant="primary" type="submit" isLoading={busy}
            isDisabled={!provider.id.trim() || duplicate || stale || draft.keyRejected} />
        </HStack>
      </HStack>
    </form>;
}

function HarnessForm({item, busy, change, revision}: {item: HarnessDefault; busy: boolean; change: EditModel; revision: string}) {
  const [draft, setDraft] = useState<{model: string; effort: string; revision: string; beforeModel: string; beforeEffort: string}>();
  const value = draft ?? item;
  return <form className="preferences-fields" onSubmit={event => {
    event.preventDefault();
    if (draft) {
      const {revision: baseline, ...fields} = draft;
      void change({kind: 'harness', id: item.harness, ...fields}, baseline).then(saved => {if (saved) setDraft(undefined);});
    }
  }}>
    <Heading level={4}>{item.name}</Heading>
    {item.configPath && <Text type="supporting">{item.configPath}</Text>}
    <label>Model<input value={value.model} disabled={busy}
      onChange={event => setDraft({...draft ?? {effort: item.effort, revision, beforeModel: item.model, beforeEffort: item.effort}, model: event.currentTarget.value})} /></label>
    <label>Thinking level<select value={value.effort} disabled={busy}
      onChange={event => setDraft({...draft ?? {model: item.model, revision, beforeModel: item.model, beforeEffort: item.effort}, effort: event.currentTarget.value})}>
      <option value="">Default</option>
      {value.effort && !item.efforts.includes(value.effort) && <option value={value.effort}>{value.effort}</option>}
      {item.efforts.map(effort => <option key={effort}>{effort}</option>)}
    </select></label>
    <Button label={`Save ${item.name} defaults`} type="submit" size="sm" isDisabled={busy || !draft} />
    {draft && <Button label="Discard changes" type="button" variant="ghost" size="sm" isDisabled={busy} onClick={() => setDraft(undefined)} />}
  </form>;
}

type RolesSlot = {ModelRoles: ComponentType<{settings?: ModelSettings}>};

function Settings({screen, providers, editor, edit, view, ModelRoles}: RolesSlot & {
  screen: PollTarget; providers: boolean; editor?: Editor; edit: (item?: Editor, saved?: boolean) => void; view: (id: string) => void;
}) {
  const resource = useDomainResource(loadSettings, screen, settingsStamp);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{error?: string; notice?: string; provider?: string}>({});
  const settings = resource.value;
  const savedProvider = message.provider;
  const change: EditModel = async (action, revision = settings?.revision) => {
    if (!revision || busy) return false;
    setBusy(true);
    setMessage({});
    try {
      const saved = await window.omgui.modelsEdit(revision, action);
      if (!saved) return false;
      resource.setValue(saved);
      window.dispatchEvent(new CustomEvent('omgui:modelsRefresh', {detail: saved.stamp}));
      let notice = 'Model settings saved.';
      if (action.kind === 'customProvider' && !saved.catalogError && action.value.models.length) {
        const enabled = new Set(saved.models.filter(row => row.enabled).map(row => row.selector));
        const missing = action.value.models.some(id => !enabled.has(`${action.value.id}/${id}`));
        notice = missing ? 'Provider saved. Check authentication and enabled models for missing IDs.'
          : `Provider ${action.value.id} saved.`;
        setMessage({notice, provider: missing ? undefined : action.value.id});
      } else setMessage({notice});
      return true;
    } catch (cause) { setMessage({error: modelErrorText(cause)}); return false; }
    finally { setBusy(false); }
  };
  return <>
    {!providers && <ModelRoles settings={settings} />}
    <ResourceStatus error={resource.error && modelErrorText(resource.error)} reload={resource.reload} loading={!settings} />
    {!settings && editor && <Button label="Cancel" variant="ghost" onClick={() => edit()} />}
    {settings && <VStack gap={4}>
      {!editor && <Feedback error={message.error} />}
      {message.notice && !editor && <HStack gap={2} vAlign="center" wrap="wrap">
        <Icon icon="success" color="success" /><Feedback notice={message.notice} />
        {savedProvider && <Button label="View models" size="sm" onClick={() => view(savedProvider)} />}
      </HStack>}
      {settings.catalogError && <Feedback error={`Catalog not updated. ${modelErrorText(settings.catalogError)}`} />}
      {editor ? <ProviderEditor {...{settings, busy, change, editor}} error={message.error}
        close={cancel => { if (cancel) setMessage({}); edit(undefined, !cancel); }} />
        : providers ? <ProviderList {...{settings, busy, change, edit}} /> : <>
      <details className="models-section">
        <summary>Enabled models · {settings.models.filter(item => item.enabled).length} of {settings.models.length}</summary>
        {settings.models.length === 0 && <Text type="supporting">No models reported by omp.</Text>}
        <ul className="preferences-list">{settings.models.map(model => <li key={model.selector}>
          <label><input type="checkbox" checked={model.enabled} disabled={busy}
            onChange={event => void change({kind: 'model', id: model.selector, enabled: event.currentTarget.checked})} /> {model.selector}</label>
        </li>)}</ul>
      </details>
      <details className="models-section">
        <summary>Model overrides · {settings.overrides.length}</summary>
        <Overrides {...{settings, busy, change}} />
      </details>
      {settings.harnesses.length > 0 && <details className="models-section">
        <summary>Harness defaults</summary>
        <VStack gap={4}>{settings.harnesses.map(item => <HarnessForm key={item.harness} revision={settings.revision} {...{item, busy, change}} />)}</VStack>
      </details>}
      <HStack><Button label="Reload model settings" variant="ghost" size="sm" isDisabled={busy} onClick={resource.reload} /></HStack>
      </>}
    </VStack>}
  </>;
}

export function ModelsScreen({session, harness, project, onOpenAccounts, isDetached, ModelRoles}: SessionTarget & RolesSlot & {
  onOpenAccounts: () => void; isDetached: boolean;
}) {
  const {AccountsPanel} = useSlots();
  const screen = useRef<HTMLElement>(null);
  const [page, setPage] = useState<'Catalog' | 'Providers' | 'Model settings' | 'Accounts'>('Catalog');
  const [editor, setEditor] = useState<Editor>();
  const [search, setSearch] = useState('');
  const navigate = (next: typeof page) => {
    screen.current?.scrollTo(0, 0);
    setPage(next);
  };
  const edit = (item?: Editor, saved = false) => {
    navigate(saved ? 'Providers' : page);
    setEditor(item);
  };
  return <VStack ref={screen} className="preferences-panel standalone-domain models-screen" width="100%" gap={4} role="region" aria-label="Models">
    {editor ? <HStack gap={2} vAlign="center">
      <ComposerIcon name="model" />
      <Heading level={2}>{editor === 'new' ? 'Add provider' : `Edit ${editor.id}`}</Heading>
    </HStack> : <VStack gap={3}>
      <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap">
        <Heading level={2}>Models</Heading>
        {(page === 'Catalog' || page === 'Providers') && <Button label="Add provider" variant="primary" size="sm"
          icon={<Icon icon={PlusIcon} />} onClick={() => edit('new')} />}
      </HStack>
      <HStack className="models-nav" gap={1} role="group" aria-label="Models sections" wrap="wrap">
        {(['Catalog', 'Providers', 'Model settings', 'Accounts'] as const).map(section =>
          <Button key={section} label={section} size="sm" variant={page === section ? 'secondary' : 'ghost'}
            aria-pressed={section === 'Accounts' && !isDetached ? undefined : page === section}
            onClick={() => section === 'Accounts' && !isDetached ? onOpenAccounts() : navigate(section)} />)}
      </HStack>
    </VStack>}
    {page === 'Catalog' && !editor ? <Catalog {...{session, harness, project, screen, search, setSearch}} />
      : page === 'Accounts' ? <AccountsPanel />
      : <Settings key={editor ? 'Providers' : page} ModelRoles={ModelRoles} screen={screen}
          providers={!!editor || page === 'Providers'} editor={editor} edit={edit}
          view={id => { setSearch(`${id}/`); navigate('Catalog'); }} />}
  </VStack>;
}
