export function splitSelectors(value: string) {
  return value.split(/[\n,]/).map(item => item.trim()).filter(Boolean);
}

export type DocumentTab = 'rules' | 'agents' | 'skills';
type DocumentKind = DocumentTab | 'instructions';
export interface DocumentKey {kind: DocumentKind; scope: 'global' | 'project'; name: string}
export interface DocumentRow {key: DocumentKey; path: string; exists: boolean}
export interface PreferencesDocument {text: string; revision: string | null}
export interface RuleEdit {key: DocumentKey; revision: string | null; text: string | null}
export interface PreferencesProject {token: string; label: string}
export interface Selectors {candidates: string[]; fallbacks: string[]}
type ModelRole = ({role: string} & Selectors) | {role: string; error: string};
export interface RoleInventory {target: string; revision: string; roles: ModelRole[]}
export interface ModelRoleEdit {target: string; role: string; before: Selectors; after: Selectors}

export type BusySendMode = 'queue' | 'steer';

export type ComposerGlowSettings = {
  enabled: boolean;
  working: boolean;
  voice: boolean;
  waiting: boolean;
  palette: 'lime' | 'sunset' | 'white' | 'custom';
  colors: [string, string, string];
  source: 'microphone' | 'speech' | 'both';
};

export interface InteropLimits {depth: string; children: string; live: string}

export interface PreferencesSettings {
  defaultHarness: string;
  colorScheme: 'light' | 'dark' | null;
  reduceMotion: boolean | null;
  chatLineLength: number | null;
  chatTextSize: number;
  composerGlow: ComposerGlowSettings;
  busyMessageMode: BusySendMode;
  interopEnabled: boolean;
  interopLimits: InteropLimits;
  harnesses: {
    id: string; label: string; appRules: boolean | null;
    interopInject: boolean | null; interopTarget: boolean | null; interopRestriction: string | null;
    interopCallerMode: boolean | null;
  }[];
}
export interface ConfiguredTools {
  servers: {name: string; enabled: boolean}[];
  remoteHosts: string[];
}
export type SettingEdit =
  | {kind: 'defaultHarness'; value: string}
  | {kind: 'colorScheme'; value: PreferencesSettings['colorScheme']}
  | {kind: 'reduceMotion'; value: boolean | null}
  | {kind: 'chatLineLength'; value: number | null}
  | {kind: 'chatTextSize'; value: number}
  | {kind: 'composerGlow'; value: ComposerGlowSettings}
  | {kind: 'busyMessageMode'; value: BusySendMode}
  | {kind: 'interopEnabled'; value: boolean}
  | {kind: 'interopHarness'; harness: string; injection: boolean; value: boolean}
  | {kind: 'interopCallerMode'; harness: string; value: boolean}
  | {kind: 'interopLimits'; value: InteropLimits}
  | {kind: 'appRules'; harness: string; value: boolean};
export interface PreferencesApi {
  preferencesChooseProject(): Promise<PreferencesProject | null>;
  preferencesDocuments(project: string | null, tab: DocumentTab): Promise<DocumentRow[]>;
  preferencesReadDocument(project: string | null, key: DocumentKey): Promise<PreferencesDocument>;
  preferencesEditRule(project: string | null, edit: RuleEdit): Promise<PreferencesDocument | null>;
  preferencesModelRoles(revision: string | null): Promise<RoleInventory | null>;
  preferencesEditModelRole(edit: ModelRoleEdit): Promise<void>;
  preferencesTools(): Promise<ConfiguredTools>;
  preferencesSettings(): Promise<PreferencesSettings>;
  preferencesEditSetting(edit: SettingEdit): Promise<PreferencesSettings | null>;
}

export interface WindowSettingsApi {
  backgroundMode(): Promise<boolean>;
  setBackgroundMode(enabled: boolean): Promise<void>;
  quitApp(): Promise<void>;
  readonly fastRefresh?: {enabled: boolean; toggle(): Promise<void>};
}

export type ModelRolesProps = {settingsStamp?: string};
