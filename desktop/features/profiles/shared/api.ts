export type ProfilePlace = 'topbar' | 'composer' | 'tile';
export type ProfileOrigin = 'local' | 'imported';

export interface ProfileButton {
  id: string;
  label: string;
  icon: string | null;
  tooltip: string | null;
  keys: string | null;
  iconOnly: boolean;
  steps: string[];
  script: string | null;
  file: string | null;
}

export interface ProfileBar {
  id: string;
  place: ProfilePlace;
  buttons: string[];
}

export type ProfileLayoutTile =
  | {split: 'row' | 'column'; ratio: number; a: ProfileLayoutTile; b: ProfileLayoutTile}
  | {tabs: string[]; active: number};

export interface ProfileHiddenStack {
  tabs: string[];
  active: number;
  beside: string;
  besideEnd: string | null;
  axis: 'row' | 'column';
  after: boolean;
  ratio: number;
}

export interface ProfileWindowTab {
  tab: string;
  width: number;
  height: number;
}

export interface ProfileLayout {
  main: ProfileLayoutTile;
  hidden: ProfileHiddenStack[];
  windows: ProfileWindowTab[];
}

export interface ProfileSummary {
  slug: string;
  name: string;
  isActive: boolean;
}

export interface ActiveProfile {
  slug: string;
  name: string;
  origin: ProfileOrigin;
  layout: ProfileLayout;
  bars: ProfileBar[];
  buttons: ProfileButton[];
}

export interface ProfilesSnapshot {
  activeSlug: string;
  profiles: ProfileSummary[];
  active: ActiveProfile | null;
  activeError: string | null;
  notices: string[];
}

export interface CreateProfileInput {
  name: string;
  sourceSlug: string;
  chatFirstPreview: boolean;
  layout?: ProfileLayout;
}

export interface ProfileCreateResult {
  createdSlug: string;
  snapshot: ProfilesSnapshot;
}

export interface SaveButtonInput {
  previousId: string | null;
  button: ProfileButton;
  bars: string[];
}

export type BarEditInput =
  | {kind: 'add' | 'move'; id: string; place: ProfilePlace}
  | {kind: 'remove'; id: string};

export interface ProfileExportResult {
  path: string;
  warnings: string[];
}

export interface ProfileImportResult {
  slug: string;
  warnings: string[];
  snapshot: ProfilesSnapshot;
}

export type ButtonAction =
  | {kind: 'command' | 'prompt' | 'insert' | 'shell' | 'open' | 'close' | 'focus' | 'theme' | 'profile' | 'notify' | 'copy'; value: string}
  | {kind: 'set'; key: string; value: string};

const UNARY_STEP_KINDS = [
  'prompt', 'insert', 'shell', 'open', 'close', 'focus', 'theme', 'profile', 'notify', 'copy',
] as const satisfies readonly Exclude<ButtonAction['kind'], 'command' | 'set'>[];

function parseButtonStep(rawStep: string): ButtonAction | string {
  const trimmed = rawStep.trim();
  if (!trimmed) return 'Step is empty.';
  const colon = trimmed.indexOf(':');
  if (colon >= 0) {
    const prefix = trimmed.slice(0, colon).trim();
    const rest = trimmed.slice(colon + 1).trim();
    const kind = UNARY_STEP_KINDS.find(name => name === prefix);
    if (kind) return {kind, value: rest};
    if (prefix === 'set') {
      const eq = rest.indexOf('=');
      const key = eq >= 0 ? rest.slice(0, eq).trim() : '';
      if (eq >= 0 && key) return {kind: 'set', key, value: rest.slice(eq + 1).trim()};
      return 'Malformed `set:` step (expected `set: key=value`).';
    }
  }
  if (trimmed.startsWith('button.')) return 'Nested `button.*` references are not allowed.';
  return {kind: 'command', value: trimmed};
}

export function previewButtonStep(step: string, origin: ProfileOrigin): ButtonAction | string {
  const action = parseButtonStep(step);
  if (typeof action === 'string' || origin === 'local') return action;
  return importedPolicyViolation(action) ?? action;
}

export function importedPolicyViolation(action: ButtonAction): string | null {
  let command: string;
  switch (action.kind) {
    case 'command': command = action.value; break;
    case 'open': command = `tab.${action.value}`; break;
    case 'theme': command = `theme.${action.value}`; break;
    case 'profile': command = `profile.${action.value}`; break;
    default: return null;
  }
  return command === 'tab.diff' ? null : `Command \`${command}\` is not allowed for imported profiles.`;
}

export interface ProfileButtonContext {
  session: string | null;
  busy: boolean;
  project: string | null;
  cwd: string;
  profile: string;
  theme: string;
  tiles: readonly string[];
  draft: string;
}

export interface PreparedButton {
  id: string;
  origin: ProfileOrigin;
  actions: ButtonAction[];
  shellCwd: string | null;
}

export interface ProfilesApi {
  profilesSnapshot(): Promise<ProfilesSnapshot>;
  profilesSwitch(slug: string): Promise<ProfilesSnapshot>;
  profilesCreate(input: CreateProfileInput): Promise<ProfileCreateResult>;
  profilesRename(slug: string, name: string): Promise<ProfilesSnapshot>;
  profilesDelete(slug: string): Promise<ProfilesSnapshot>;
  profilesSaveLayout(layout: ProfileLayout): Promise<ProfilesSnapshot>;
  profilesExport(slug: string): Promise<ProfileExportResult | null>;
  profilesImport(): Promise<ProfileImportResult | null>;
  profilesOpenFolder(): Promise<void>;
  profilesSaveButton(input: SaveButtonInput): Promise<ProfilesSnapshot>;
  profilesDeleteButton(id: string): Promise<ProfilesSnapshot>;
  profilesSaveBar(input: BarEditInput): Promise<ProfilesSnapshot>;
  profilesPrepareButton(slug: string, id: string, context: ProfileButtonContext): Promise<PreparedButton>;
  profilesConfirmButton(planId: string): Promise<PreparedButton>;
  profilesRunButtonShell(planId: string, index: number): Promise<string | null>;
  profilesFinishButton(planId: string): Promise<void>;
}

const RESERVED_SLUGS = new Set([
  'con', 'prn', 'aux', 'nul',
  'com1', 'com2', 'com3', 'com4', 'com5', 'com6', 'com7', 'com8', 'com9',
  'lpt1', 'lpt2', 'lpt3', 'lpt4', 'lpt5', 'lpt6', 'lpt7', 'lpt8', 'lpt9',
]);

export const MAX_CONTROL_ID = 128;

export function isValidControlId(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= MAX_CONTROL_ID &&
    !/[^a-z0-9-]/.test(value);
}

export function isValidProfileSlug(value: unknown): value is string {
  return isValidControlId(value) && !RESERVED_SLUGS.has(value);
}

export const PINNED_COMPOSER_BAR = 'pinned';

export const BAR_PLACE_LABELS: Record<ProfilePlace, string> = {
  topbar: 'Topbar',
  composer: 'Composer',
  tile: 'Tile',
};

export function deriveControlId(label: string): string {
  return label
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean)
    .join('-');
}

export function buttonSourceKind(button: Pick<ProfileButton, 'steps' | 'script' | 'file'>): 'steps' | 'script' | 'file' {
  if (button.script !== null) return 'script';
  if (button.file !== null) return 'file';
  return 'steps';
}

export function buttonBarIds(bars: readonly ProfileBar[], buttonId: string): string[] {
  return bars.filter(bar => bar.buttons.includes(buttonId)).map(bar => bar.id);
}

export function unassignedButtons(bars: readonly ProfileBar[], buttons: readonly ProfileButton[]): ProfileButton[] {
  const assigned = new Set<string>();
  for (const bar of bars) {
    for (const id of bar.buttons) assigned.add(id);
  }
  return buttons.filter(button => !assigned.has(button.id));
}

export const profileGestures = {
  profiles: [
    'profilesExport', 'profilesImport', 'profilesOpenFolder', 'profilesDelete',
  ],
  chat: ['profilesPrepareButton'], composer: ['profilesPrepareButton'], buttons: ['profilesPrepareButton'],
} as const;
