import {useCallback, useId, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {VStack} from '@astryxdesign/core/Layout';
import {Heading, Text} from '@astryxdesign/core/Text';
import {AccountsPanel} from './AccountsPanel';
import {ModelRoles} from './PreferencesPanel';
import {modelErrorText} from './modelError';
import {Feedback, loadCatalog, ResourceStatus, Screen, splitSelectors, useApplyModel, useDomainResource, type PollTarget, type SessionTarget} from './domainScreenControls';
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

function Catalog(target: SessionTarget & {screen: PollTarget}) {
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
  const [search, setSearch] = useState('');
  const query = search.trim().toLowerCase();
  const terms = query.split(/\s+/);
  const matches = (name: string) => terms.every(term => name.toLowerCase().includes(term));
  const models = resource.value ? query ? resource.value.models.filter(model => matches(`${model.name} ${model.selector} ${model.provider}`)) : resource.value.models : [];
  const roles = resource.value ? query ? resource.value.roles.filter(role => matches(`${role.role} ${role.selector}`)) : resource.value.roles : [];
  return <>
    <VStack className="preferences-actions" gap={2}>
      <label>Search catalog<input type="search" value={search} onChange={event => setSearch(event.currentTarget.value)} /></label>
      <Button label="Refresh catalog" variant="ghost" size="sm" onClick={refresh} />
    </VStack>
    {!apply.enabled && <Text type="supporting">Select an omp session or choose omp for a new session to use a model from this catalog.</Text>}
    {session ? <CurrentSelection key={session} session={session} screen={target.screen} error={apply.error} notice={apply.notice} />
      : <Feedback error={apply.error && modelErrorText(apply.error)} notice={apply.notice} />}
    <ResourceStatus error={resource.error && modelErrorText(resource.error)} reload={refresh} loading={!resource.value} />
    {resource.value && (models.length || roles.length ? <ul className="preferences-list" aria-label="Available models and roles">
      {roles.map(role => <li key={`@${role.role}`}>
        <Text as="p">@{role.role} · {role.selector}</Text>
        <Button label={`Use @${role.role}`} variant="secondary" size="sm" isDisabled={!apply.enabled || apply.busy} onClick={() => void apply.apply('role', role.role)} />
      </li>)}
      {models.map(model => <li key={model.selector}>
        <VStack gap={0}><Text as="p">{model.name}</Text><Text type="supporting" as="p">{model.provider} · {model.selector}</Text></VStack>
        <Button label={`Use ${model.selector}`} variant="secondary" size="sm" isDisabled={!apply.enabled || apply.busy} onClick={() => void apply.apply('model', model.selector)} />
      </li>)}
    </ul> : <Text as="p" role="status">{search.trim() ? 'No matching models or roles.' : 'No models are available. Check provider accounts.'}</Text>)}
  </>;
}

function Overrides({settings, busy, change}: {settings: ModelSettings; busy: boolean; change: EditModel}) {
  const [draft, setDraft] = useState<ModelOverride & {revision: string; existing: boolean}>();
  const selectorsId = useId();
  return <VStack gap={2}>
    <Heading level={3}>Model overrides</Heading>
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
function Providers({settings, busy, change}: {settings: ModelSettings; busy: boolean; change: EditModel}) {
  const [draft, setDraft] = useState<{value: CustomProvider; ids: string; original?: CustomProvider; revision: string; keyRejected?: boolean}>();
  const original = draft?.original;
  const provider = draft?.value;
  const keepAuth = original && provider && original.auth === provider.auth &&
    (provider.auth !== 'apiKey' || (original.apiKeyEnv ?? '') === (provider.apiKeyEnv ?? ''));
  const duplicate = !original && provider && settings.customProviders.some(item => item.id === provider.id);
  const stale = draft && draft.revision !== settings.revision;
  const current = stale && original && settings.customProviders.find(item => item.id === original.id);
  const canResume = !original ? !duplicate : current && current.baseUrl === original.baseUrl && current.api === original.api &&
    current.auth === original.auth && current.apiKeyEnv === original.apiKeyEnv &&
    current.models.length === original.models.length && current.models.every((id, index) => id === original.models[index]);
  const authWarning = original && provider && (
    !keepAuth && original.apiKeyEnv !== '' ? 'Saving replaces or removes the existing API key setting in models.yml.'
    : keepAuth && original.baseUrl !== provider.baseUrl && provider.auth !== 'none' ? 'Only use a trusted URL. This endpoint will use the existing authentication.'
    : undefined
  );
  return <VStack gap={2}>
    <Heading level={3}>Providers</Heading>
    <Text type="supporting">Enabled providers and custom endpoints. Use Accounts to manage sign-in and credentials.</Text>
    <ul className="preferences-list">{settings.providers.map(provider => <li key={provider.id}>
      <label><input type="checkbox" checked={provider.enabled} disabled={busy}
        onChange={event => void change({kind: 'provider', id: provider.id, enabled: event.currentTarget.checked})} /> {provider.name || provider.id}</label>
    </li>)}</ul>
    <Heading level={3}>Custom providers</Heading>
    <ul className="preferences-list">{settings.customProviders.map(value => <li key={value.id}>
      <Text as="p">{value.id}</Text>
      <Button label={`Edit ${value.id}`} variant="secondary" size="sm" isDisabled={busy || !!draft}
        onClick={() => setDraft({value, ids: value.models.join(', '), original: value, revision: settings.revision})} />
    </li>)}</ul>
    <Button label="Add custom provider" size="sm" variant="secondary" isDisabled={busy || !!draft}
      onClick={() => setDraft({value: {id: '', api: '', baseUrl: '', models: [], auth: 'none', apiKeyEnv: ''}, ids: '', revision: settings.revision})} />
    {draft && provider && <form className="preferences-fields" onSubmit={event => {
      event.preventDefault();
      if (duplicate || stale || draft.keyRejected) return;
      const auth = keepAuth ? 'keep' : provider.auth;
      const apiKeyEnv = auth === 'apiKey' ? provider.apiKeyEnv ?? '' : '';
      void change({kind: 'customProvider', value: {...provider, models: splitSelectors(draft.ids), auth, apiKeyEnv}}, draft.revision)
        .then(saved => {if (saved) setDraft(undefined);});
    }}>
      <label>Provider ID<input value={provider.id} required disabled={busy || !!original} maxLength={128}
        pattern="(?:[a-zA-Z0-9_.]|-)+" title="Use letters, numbers, dots, underscores or hyphens."
        onChange={event => setDraft({...draft, value: {...provider, id: event.currentTarget.value}})} /></label>
      <Text type="supporting">Choose a local name like lab. In lab/team/model, lab is the provider ID and team/model is the server’s model ID.</Text>
      {duplicate && <Feedback error="This provider ID is in use. Choose a different ID or cancel and edit the existing provider." />}
      <label>Base URL<input type="url" value={provider.baseUrl} disabled={busy} placeholder="http://localhost:1234/v1"
        onChange={event => setDraft({...draft, value: {...provider, baseUrl: event.currentTarget.value}})} /></label>
      <label>API<select value={provider.api} disabled={busy} onChange={event => setDraft({...draft, value: {...provider, api: event.currentTarget.value}})}>
        <option value="">Default</option>
        {provider.api && !settings.apis.includes(provider.api) && <option value={provider.api}>{provider.api}</option>}
        {settings.apis.map(api => <option key={api}>{api}</option>)}
      </select></label>
      <label>Authentication<select disabled={busy} value={provider.auth}
        onChange={event => setDraft({...draft, keyRejected: false, value: {...provider, auth: event.currentTarget.value as CustomProvider['auth']}})}>
        <option value="none">None</option>
        <option value="apiKey">API key</option>
        <option value="oauth">OAuth</option>
      </select></label>
      {provider.auth === 'apiKey' && <>
        <label>API key variable<input disabled={busy} value={provider.apiKeyEnv ?? ''} placeholder="LOCAL_API_KEY"
          required={!keepAuth || (original?.apiKeyEnv === '' && !!draft.ids.trim())} autoComplete="off" spellCheck={false}
          pattern="[A-Z_][A-Z0-9_]*" title="Enter an environment variable name like LOCAL_API_KEY, never a key or a command."
          onChange={event => {
            if (event.currentTarget.validity.patternMismatch) setDraft({...draft, keyRejected: true});
            else setDraft({...draft, keyRejected: false, value: {...provider, apiKeyEnv: event.currentTarget.value}});
          }} /></label>
        <Text type="supporting">Enter the name of a variable available to omp, never the key itself. Use A–Z, digits and underscores; don’t start with a digit.</Text>
        {draft.keyRejected && <Feedback error="Invalid variable name. The field was not changed." />}
        {original?.apiKeyEnv === null && original.auth === 'apiKey' &&
          <Text type="supporting">Leave blank to keep the private credential in models.yml.</Text>}
      </>}
      {provider.auth === 'oauth' && <Text type="supporting">Only for providers supporting OAuth in omp. Sign in through Accounts.</Text>}
      {authWarning && <Text as="p" role="status">{authWarning}</Text>}
      <label>Model IDs<textarea value={draft.ids} disabled={busy} onChange={event => setDraft({...draft, ids: event.currentTarget.value})} /></label>
      <Text type="supporting">Use the exact IDs the server reports, separated by commas or new lines. Don’t add the local provider ID.</Text>
      {stale && (canResume ? <>
        <Text as="p" role="status">Settings changed on disk. Review the endpoint before continuing. Private credentials may have changed.</Text>
        <Button label="Continue draft with latest settings" type="button" size="sm" isDisabled={busy}
          onClick={() => setDraft({...draft, revision: settings.revision})} />
      </> : <Feedback error="This provider changed on disk. Your draft is still here. Copy any changes to keep, then cancel and reopen the form." />)}
      <VStack className="preferences-actions" gap={2}>
        <Button label="Save provider" type="submit" isDisabled={busy || !provider.id.trim() || duplicate || stale || draft.keyRejected} />
        {original && <Button label="Remove provider…" type="button" variant="secondary" isDisabled={busy || stale}
          onClick={() => void change({kind: 'removeCustomProvider', id: original.id}, draft.revision).then(saved => {if (saved) setDraft(undefined);})} />}
        <Button label="Cancel" type="button" variant="ghost" isDisabled={busy} onClick={() => setDraft(undefined)} />
      </VStack>
    </form>}
  </VStack>;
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

function Settings({screen}: {screen: PollTarget}) {
  const resource = useDomainResource(loadSettings, screen, settingsStamp);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{error?: string; notice?: string}>({});
  const settings = resource.value;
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
        notice += missing ? ' Some models are not enabled or were not reported by omp. Check authentication and enabled models.'
          : ' Models are listed under Enabled models. Choose one in the catalog to switch.';
      }
      setMessage({notice});
      return true;
    } catch (cause) { setMessage({error: modelErrorText(cause)}); return false; }
    finally { setBusy(false); }
  };
  return <>
    <ModelRoles settings={settings} />
    <ResourceStatus error={resource.error && modelErrorText(resource.error)} reload={resource.reload} loading={!settings} />
    {settings && <VStack gap={4}>
      <Feedback {...message} />
      {settings.catalogError && <Feedback error={`Catalog not updated. ${modelErrorText(settings.catalogError)}`} />}
      <Providers {...{settings, busy, change}} />
      <VStack gap={2}>
        <Heading level={3}>Enabled models</Heading>
        {settings.models.length === 0 && <Text type="supporting">No models reported by omp.</Text>}
        <ul className="preferences-list">{settings.models.map(model => <li key={model.selector}>
          <label><input type="checkbox" checked={model.enabled} disabled={busy}
            onChange={event => void change({kind: 'model', id: model.selector, enabled: event.currentTarget.checked})} /> {model.selector}</label>
        </li>)}</ul>
      </VStack>
      <Overrides {...{settings, busy, change}} />
      {settings.harnesses.length > 0 && <VStack gap={3}>
        <Heading level={3}>Harness defaults</Heading>{settings.harnesses.map(item => <HarnessForm key={item.harness} revision={settings.revision} {...{item, busy, change}} />)}
      </VStack>}
      <Button label="Reload model settings" variant="ghost" size="sm" isDisabled={busy} onClick={resource.reload} />
    </VStack>}
  </>;
}

export function ModelsScreen({session, harness, project, onOpenAccounts, isDetached}: SessionTarget & {onOpenAccounts: () => void; isDetached: boolean}) {
  const screen = useRef<HTMLElement>(null);
  const [page, setPage] = useState<'Catalog' | 'Model settings' | 'Accounts'>('Catalog');
  return <Screen title="Models" ref={screen}>
    <VStack className="preferences-actions" gap={2} role="group" aria-label="Models sections">
      <Button label="Catalog" variant={page === 'Catalog' ? 'secondary' : 'ghost'} aria-pressed={page === 'Catalog'} onClick={() => setPage('Catalog')} size="sm" />
      <Button label="Model settings" variant={page === 'Model settings' ? 'secondary' : 'ghost'} aria-pressed={page === 'Model settings'} onClick={() => setPage('Model settings')} size="sm" />
      <Button label="Accounts…" variant={page === 'Accounts' ? 'secondary' : 'ghost'} aria-pressed={isDetached ? page === 'Accounts' : undefined}
        size="sm" onClick={() => isDetached ? setPage('Accounts') : onOpenAccounts()} />
    </VStack>
    {page === 'Catalog' ? <Catalog {...{session, harness, project, screen}} /> : page === 'Model settings' ? <Settings screen={screen} />
      : <AccountsPanel />}
  </Screen>;
}
