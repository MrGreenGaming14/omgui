import {useMemo, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {Collapsible} from '@astryxdesign/core/Collapsible';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Selector} from '@astryxdesign/core/Selector';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextArea} from '@astryxdesign/core/TextArea';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {ThemeEdit, ThemeSnapshot} from '../shared/theme';
import {useLiveTheme} from './liveTheme';
import {thoughtStreamKey, thoughtStreamMode, type ThoughtStreamMode} from './thoughtStream';
import {availableThemeId, contrastRatio, dependentThemes, isUserTheme, keyGroups, recipeKeys, recipeStates} from './themeAppearanceModel';

type Apply = (edit: ThemeEdit, message?: string) => Promise<boolean>;
type Choice = ThemeSnapshot['choices'][number];
const options = (values: Iterable<string>) => Array.from(values, value => ({value, label: value}));
const thoughtStreams: Record<ThoughtStreamMode, {label: string; description: string}> = {
  omgui: {label: 'Native omgui', description: 'Group past activity and open the latest tool call.'},
  omp: {label: 'Show everything', description: 'Expand every tool call and show full thoughts as they arrive.'},
  codex: {label: 'Codex', description: 'Start all thoughts and tool calls collapsed.'},
  claude: {label: 'Claude', description: 'Hide routine activity and rotate a working word while the session runs.'},
};
const thoughtStreamOptions = [
  {value: 'theme', label: 'Follow theme'},
  ...Object.entries(thoughtStreams).map(([value, {label}]) => ({value, label})),
];

function ValueEditor({snapshot, token, busy, apply}: {snapshot: ThemeSnapshot; token: string; busy: boolean; apply: Apply}) {
  const override = snapshot.overrides[token];
  const resolved = snapshot.values[token];
  const source = snapshot.sources[token];
  const [draft, setDraft] = useState<string>();
  const input = draft ?? override ?? resolved ?? '';
  const editable = token !== 'window.ground.image';
  const candidate = input.trim();
  const canApply = editable && !busy && !!candidate && draft !== undefined && candidate !== override;
  const submit = () => {
    if (canApply) void apply({kind: 'override', key: token, value: candidate}, 'Override applied.').then(ok => {
      if (ok) setDraft(undefined);
    });
  };
  return <VStack gap={2}>
    <VStack as="dl" gap={1} style={{margin: 0, overflowWrap: 'anywhere'}}>
      <VStack as="dt"><Text type="label">Effective value</Text></VStack>
      <HStack as="dd" gap={2} style={{margin: 0}}>
        {resolved !== undefined && /^#[0-9a-f]{6}([0-9a-f]{2})?$/i.test(resolved) &&
          <VStack as="span" aria-hidden="true" width="1em" height="1em"
            style={{backgroundColor: resolved, border: 'thin solid var(--color-border)', flexShrink: 0}} />}
        <Text type="code">{resolved ?? 'Not set'}</Text>
      </HStack>
      <VStack as="dt"><Text type="label">Source</Text></VStack>
      <VStack as="dd" style={{margin: 0}}><Text type="supporting">{source ?? 'Not set'}</Text></VStack>
      {override !== undefined && <><VStack as="dt"><Text type="label">Profile override</Text></VStack>
        <VStack as="dd" style={{margin: 0}}><Text type="code">{override}</Text></VStack></>}
    </VStack>
    {editable ? <>
      {token === 'icon.set' && <Text type="supporting">Custom icon sets must be installed in a theme folder.</Text>}
      {token === 'window.ground.gradient.stops' && <Text type="supporting">Enter a TOML array, for example <code>["#000000", "#334488"]</code>.</Text>}
      <TextInput label={`Override ${token}`} value={input} isDisabled={busy} onChange={setDraft} onEnter={submit} />
      <HStack gap={2} wrap="wrap">
        <Button size="sm" label="Apply override" variant="primary" isDisabled={!canApply} onClick={submit} />
        <Button size="sm" label="Reset override" variant="ghost" isDisabled={busy || override === undefined}
          onClick={() => void apply({kind: 'override', key: token, value: null}, 'Override reset.').then(ok => {
            if (ok) setDraft(undefined);
          })} />
      </HStack>
    </> : <Text type="supporting">Ground images must be installed in a theme folder.</Text>}
  </VStack>;
}

function ThoughtStreamControl({snapshot, busy, apply}: {snapshot: ThemeSnapshot; busy: boolean; apply: Apply}) {
  const selected = snapshot.overrides[thoughtStreamKey] ?? 'theme';
  const {label, description} = thoughtStreams[thoughtStreamMode(snapshot.values)];
  return <VStack gap={1}>
    <Selector label="Thought stream" value={selected} options={thoughtStreamOptions} width="100%" size="sm"
      isDisabled={busy} description={selected === 'theme' ? `${label}: ${description}` : description}
      onChange={value => {
        if (!value || value === selected) return;
        void apply({kind: 'override', key: thoughtStreamKey, value: value === 'theme' ? null : value},
          value === 'theme' ? 'Thought stream follows the theme again.' : 'Thought stream saved.');
      }} />
    <Text type="supporting" color="secondary">Works with any harness. Chat can only show the details it shares.</Text>
  </VStack>;
}

function ThemeInspector({snapshot, busy, apply}: {snapshot: ThemeSnapshot; busy: boolean; apply: Apply}) {
  const groups = useMemo(() => keyGroups(snapshot.values, snapshot.overrides), [snapshot.values, snapshot.overrides]);
  const [mode, setMode] = useState<'tokens' | 'recipes'>('tokens');
  const [category, setCategory] = useState('color');
  const [part, setPart] = useState('style.button.primary');
  const [state, setState] = useState<string>('base');
  const [token, setToken] = useState('color.accent');
  const chosenPart = groups.recipes.has(part) ? part : groups.recipes.keys().next().value;
  const chosenCategory = groups.tokens.has(category) ? category : groups.tokens.keys().next().value;
  const states = chosenPart === 'style.sidebar.list' ? ['base'] : recipeStates;
  const chosenState = states.some(value => value === state) ? state : 'base';
  const fields = mode === 'recipes'
    ? chosenPart ? recipeKeys(chosenPart, chosenState, groups.recipes.get(chosenPart) ?? []) : []
    : chosenCategory ? groups.tokens.get(chosenCategory) ?? [] : [];
  const selectedKey = fields.includes(token) ? token : fields[0];
  return <Collapsible defaultIsOpen={false} trigger="Theme inspector and overrides">
    <VStack gap={3}>
      <Text type="supporting">Inspect resolved values and their sources. Overrides apply only to the current profile. Use numbers without units, colors such as #9cc4ff or accent@0.5, or the theme’s named values.</Text>
      <SegmentedControl size="sm" label="Value type" value={mode} onChange={value => {
        if (value === 'tokens' || value === 'recipes') setMode(value);
      }}>
        <SegmentedControlItem value="tokens" label="Tokens" />
        <SegmentedControlItem value="recipes" label="Recipes" />
      </SegmentedControl>
      {mode === 'tokens' ? <Selector size="sm" label="Token group" width="100%" value={chosenCategory}
        options={options(groups.tokens.keys())} onChange={value => setCategory(value ?? 'color')} />
        : <>
          <Selector size="sm" label="Component and part" width="100%" value={chosenPart}
            options={options(groups.recipes.keys())} onChange={value => setPart(value ?? 'style.button.primary')} />
          <Selector size="sm" label="Recipe state" width="100%" value={chosenState}
            options={options(states)} onChange={value => setState(value ?? 'base')} />
        </>}
      {selectedKey && <>
        <Selector size="sm" label={mode === 'tokens' ? 'Token' : 'Recipe field'} width="100%" value={selectedKey}
          options={fields.map(value => ({value, label: `${value}${Object.hasOwn(snapshot.overrides, value) ? ' (overridden)' : ''}`}))}
          onChange={value => setToken(value ?? '')} />
        <ValueEditor key={selectedKey} token={selectedKey} snapshot={snapshot} busy={busy} apply={apply} />
      </>}
    </VStack>
  </Collapsible>;
}

const sampleTabs = ['Chat', 'Terminal', 'Files', 'Changes'];
const sampleSessions = ['Accessibility review', 'Release notes', 'Research'];
const sampleMessages: Record<string, string> = {
  'Accessibility review': 'The accessibility review is ready for a second look.',
  'Release notes': 'Updated the release notes to include the new theme controls.',
  'Research': 'Compare the results before choosing a final design.',
};
const contrastPairs = [['text', 'ground'], ['text.2', 'side'], ['text.3', 'card'], ['on.accent', 'accent'],
  ['on.warn.fill', 'warn.fill'], ['on.danger.fill', 'danger.fill']];

function ThemeGallery({values}: {values: ThemeSnapshot['values']}) {
  const [narrow, setNarrow] = useState(false);
  const [enlarged, setEnlarged] = useState(false);
  const [session, setSession] = useState(sampleSessions[0]);
  const [tab, setTab] = useState(sampleTabs[0]);
  const [draft, setDraft] = useState('');
  const [message, setMessage] = useState<string>();
  const [field, setField] = useState('');
  const [deleting, setDeleting] = useState(false);
  const sample = message ?? sampleMessages[session];
  const zoom = enlarged ? 2 : 1;
  const bodySize = (Number(values['text.body']) || 14) * zoom;
  const headingSize = (Number(values['text.heading']) || 17) * zoom;
  const codeStyle = {fontSize: (Number(values['text.mono']) || 12) * zoom, whiteSpace: 'pre-wrap', overflowWrap: 'anywhere'} as const;
  return <Collapsible defaultIsOpen={false} trigger="Appearance gallery">
    <VStack gap={3}>
      <Text type="supporting">Try the active theme with sample content. Nothing in this gallery changes your settings or sessions.</Text>
      <SegmentedControl label="Preview width" size="sm" value={narrow ? 'narrow' : 'wide'} onChange={value => setNarrow(value === 'narrow')}>
        <SegmentedControlItem value="wide" label="Wide" /><SegmentedControlItem value="narrow" label="Narrow" />
      </SegmentedControl>
      <CheckboxInput label="Enlarge sample text (200%)" size="sm" value={enlarged} onChange={setEnlarged} />
      <HStack gap={2} width="100%" maxWidth={narrow ? '22.5rem' : undefined} wrap="wrap">
        <VStack as="section" padding={3} data-omgui-recipe="container.side" aria-label="Sample sessions"
          style={{flex: narrow ? '1 1 100%' : '1 1 11rem', minInlineSize: 0}}>
          <Selector label="Sample session" width="100%" options={options(sampleSessions)} value={session}
            onChange={value => {if (value) {setSession(value); setMessage(undefined); setDeleting(false);}}} />
        </VStack>
        <VStack as="section" gap={2} padding={3} data-omgui-recipe="container.card" aria-label="Sample session content"
          style={{flex: narrow ? '1 1 100%' : '2 1 19rem', minInlineSize: 0, fontSize: bodySize, overflowWrap: 'anywhere'}}>
          <VStack as="h4" style={{fontSize: headingSize}}><Text type="inherit" weight="semibold">{session}</Text></VStack>
          <Selector label="Sample view" width="100%" value={tab} options={options(sampleTabs)} onChange={value => {if (value) setTab(value);}} />
          {tab === 'Chat' ? <>
            <VStack padding={3} data-omgui-recipe="container.raised" style={{whiteSpace: 'pre-wrap'}}>
              <Text as="p" type="inherit">{sample || 'No sample message. Send another sample to restore the preview.'}</Text>
            </VStack>
            {deleting ? <VStack padding={3} gap={2} data-omgui-recipe="container.popup">
              <Text as="p" type="inherit">Delete this sample message?</Text>
              <HStack gap={2} wrap="wrap">
                <Button label="Cancel" variant="ghost" onClick={() => setDeleting(false)} />
                <Button label="Delete sample" variant="destructive" onClick={() => {setMessage(''); setDeleting(false);}} />
              </HStack>
            </VStack> : <HStack><Button label="Delete sample…" variant="ghost" isDisabled={!sample} onClick={() => setDeleting(true)} /></HStack>}
            <VStack padding={3} gap={2} align="start" data-omgui-recipe="container.composer">
              <TextArea label="Sample message" rows={2} width="100%" value={draft} onChange={setDraft} />
              <Button label="Send sample" variant="primary" isDisabled={!draft.trim()}
                onClick={() => {setMessage(draft.trim()); setDraft(''); setDeleting(false);}} />
            </VStack>
          </> : tab === 'Terminal' ? <pre style={codeStyle}>$ git status --short{'\n'} M theme.toml</pre>
            : tab === 'Changes' ? <pre style={codeStyle}><del>− radius = "card"</del>{'\n'}<ins>+ radius = "row"</ins></pre>
              : <List edge="flush">{['theme.toml', 'fonts/', 'images/'].map(path => <ListItem key={path} label={<Text type="inherit">{path}</Text>} />)}</List>}
          <TextInput label="Sample field" value={field} onChange={setField} />
          <HStack gap={2} wrap="wrap"><Button label="Secondary action" variant="secondary" onClick={() => setField('Sample value')} />
            <Button label="Disabled action" variant="primary" isDisabled /></HStack>
        </VStack>
      </HStack>
      <Heading level={4}>Text contrast</Heading>
      <Text type="supporting">Text over solid theme colors (WCAG AA target for normal text: 4.5:1). Image and gradient backgrounds are not included.</Text>
      <List edge="flush" density="compact">
        {contrastPairs.map(([fg, bg]) => {
          const ratio = contrastRatio(values[`color.${fg}`], values[`color.${bg}`]);
          const label = `${fg} on ${bg}: ${ratio === null ? 'Unavailable' : `${ratio.toFixed(2)}:1${ratio < 4.5 ? ' (below AA)' : ''}`}`;
          return <ListItem key={fg} label={<Text type="supporting">{label}</Text>}
            startContent={<VStack paddingBlock={1} paddingInline={2} aria-hidden="true"
              style={{color: values[`color.${fg}`], backgroundColor: values[`color.${bg}`], border: 'thin solid var(--color-border)'}}>
              <Text color="inherit">Aa</Text>
            </VStack>} />;
        })}
      </List>
    </VStack>
  </Collapsible>;
}

function ThemeFiles({snapshot, busy, apply}: {snapshot: ThemeSnapshot; busy: boolean; apply: Apply}) {
  const [name, setName] = useState('');
  const [includeSizing, setIncludeSizing] = useState(true);
  const [parent, setParent] = useState<string>();
  const [deletingId, setDeletingId] = useState<string>();
  const {choices, active} = snapshot;
  const users = choices.filter(choice => isUserTheme(choice.id));
  const activeChoice = choices.find(choice => choice.id === active);
  const deleting = users.find(choice => choice.id === deletingId);
  const extendable = activeChoice !== undefined && isUserTheme(active);
  const nameText = name.trim();
  const canSave = !busy && !!nameText && nameText.length <= 256;
  const exportName = `${nameText || activeChoice?.name || active} (full)`;
  const dependents = deleting ? dependentThemes(deleting.id, choices) : [];
  const themeName = (choice: Choice) => choices.find(item => item.id === choice.extends)?.name ?? choice.extends;
  const save = () => {
    if (canSave) void apply({kind: 'save', id: availableThemeId(nameText, choices), name: nameText,
      includeSizing, extend: extendable && parent === active}, `Saved “${nameText}” and made it active.`);
  };
  return <>
    <Collapsible defaultIsOpen={false} trigger="Save or export a theme">
      <VStack gap={3}>
        <Text type="supporting">Save switches to the new theme and removes the profile overrides it copied. Export writes a resolved theme without changing your profile.</Text>
        <TextInput label="Theme name" isDisabled={busy} value={name} onChange={setName} onEnter={save} />
        <CheckboxInput label="Include fonts and sizing" size="sm" value={includeSizing} isDisabled={busy} onChange={setIncludeSizing} />
        {extendable && <CheckboxInput label="Extend the current theme" size="sm" value={parent === active} isDisabled={busy}
          onChange={value => setParent(value ? active : undefined)} />}
        <HStack gap={2} wrap="wrap">
          <Button size="sm" label="Save as theme" variant="primary" isDisabled={!canSave} onClick={save} />
          <Button size="sm" label="Export resolved theme" variant="secondary" isDisabled={busy || exportName.length > 256}
            onClick={() => void apply({kind: 'export', id: availableThemeId(exportName, choices), name: exportName}, `Exported “${exportName}”.`)} />
        </HStack>
        {exportName.length > 256 && <Text type="supporting">Enter a shorter name to export the resolved theme.</Text>}
      </VStack>
    </Collapsible>
    <Collapsible defaultIsOpen={false} trigger={`Your themes (${users.length})`}>
      {users.length === 0 ? <Text type="supporting">No user themes yet.</Text> : <List edge="flush" hasDividers>
        {users.map(choice => <ListItem key={choice.id}
          label={choice.name + (choice.id === active ? ' (active)' : '')}
          description={`${choice.id}${choice.extends ? ` · extends ${themeName(choice)}` : ''}`}
          endContent={<Button label="Delete…" aria-label={`Delete ${choice.name}…`} variant="ghost"
            isDisabled={busy} onClick={() => setDeletingId(choice.id)} />} />)}
      </List>}
    </Collapsible>
    {deleting && <Dialog aria-label="Delete theme" isOpen purpose="info" width="min(90vw, 27rem)"
      onOpenChange={open => {if (!open && !busy) setDeletingId(undefined);}}>
      <VStack gap={3}>
        <DialogHeader title="Delete theme" />
        <Text as="p">Delete “{deleting.name}” ({deleting.id}) and its bundled assets?</Text>
        {dependents.length > 0 && <Text as="p">These themes extend it and will no longer load: {dependents.map(choice => `${choice.name} (${choice.id})`).join(', ')}.</Text>}
        <HStack gap={2} hAlign="end">
          <Button label="Cancel" variant="ghost" isDisabled={busy} onClick={() => setDeletingId(undefined)} />
          <Button label="Delete theme" variant="destructive" isLoading={busy} onClick={() => {
            void apply({kind: 'delete', id: deleting.id}, `Deleted “${deleting.name}”.`).then(() => setDeletingId(undefined));
          }} />
        </HStack>
      </VStack>
    </Dialog>}
  </>;
}

export function ThemeAppearance() {
  const {snapshot, error, edit} = useLiveTheme();
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<{message: string; error: boolean; activeTheme?: string}>();
  // A save confirmation belongs to the active theme. Clear it on fallback so repair cannot revive it.
  if (feedback?.activeTheme !== undefined && feedback.activeTheme !== snapshot?.active) {
    setFeedback(undefined);
  }
  const apply: Apply = async (action, message) => {
    if (busy) return false;
    setBusy(true);
    setFeedback(undefined);
    try {
      await edit(action);
      if (message) setFeedback({
        message, error: false,
        activeTheme: action.kind === 'select' || action.kind === 'save' ? action.id : undefined,
      });
      return true;
    } catch (cause) {
      setFeedback({message: cause instanceof Error ? cause.message : String(cause), error: true});
      return false;
    } finally {
      setBusy(false);
    }
  };
  return <VStack gap={3}>
    {error && <p className="preferences-error" role="alert">{error}</p>}
    {!snapshot ? !error && <Text type="supporting" role="status">Loading themes…</Text> : <>
      <Text as="p" role="status" style={{overflowWrap: 'anywhere'}}>Active profile: {(!error && snapshot.profileName) || 'Unavailable'}</Text>
      <Selector label="Theme" value={snapshot.choices.some(choice => choice.id === snapshot.active) ? snapshot.active : 'system'}
        options={snapshot.choices.map(choice => ({value: choice.id, label: choice.name}))} width="100%" size="sm" isDisabled={busy}
        onChange={value => {if (value && value !== snapshot.active) void apply({kind: 'select', id: value}, 'Theme saved.');}} />
      <CheckboxInput label="Plain background" size="sm" value={snapshot.values['window.plain'] === 'true'} isDisabled={busy}
        description="Turn off decorative backgrounds and window transparency for this profile."
        onChange={value => void apply({kind: 'plain', value})} />
      <ThoughtStreamControl snapshot={snapshot} busy={busy} apply={apply} />
      {snapshot.notices.length > 0 && <VStack gap={1} role="status">
        <Heading level={3}>Theme notices</Heading>
        {[...new Set(snapshot.notices)].map(notice => <Text key={notice} as="p" type="supporting">{notice}</Text>)}
      </VStack>}
      <ThemeGallery values={snapshot.values} />
      <ThemeInspector snapshot={snapshot} busy={busy} apply={apply} />
      <ThemeFiles snapshot={snapshot} busy={busy} apply={apply} />
    </>}
    {feedback && <p className={feedback.error ? 'preferences-error' : undefined}
      role={feedback.error ? 'alert' : 'status'}>{feedback.message}</p>}
  </VStack>;
}
