import type {SessionChatMode} from '../../sessions/shared/api';

export type SessionControlSelection =
  | {kind: 'model' | 'role' | 'effort' | 'permission'; value: string}
  | {kind: 'mode'; value: SessionChatMode}
  | {kind: 'resetModel'};

export interface SessionControlState {
  harness: string;
  model: string | null;
  role: string | null;
  effort: string | null;
  effortSupported: boolean;
  mode: SessionChatMode;
  planRequiresAsk: boolean;
  planUnavailable: string | null;
  permission: string | null;
  delegatedAccess: string | null;
  models: {id: string; name: string; efforts: string[]}[];
  roles: string[];
  roleModels: Record<string, {model: string; effort: string | null}>;
  permissions: string[];
  bound: boolean;
  modelPending: boolean;
  permissionOnResume: boolean;
  modelUnavailable: string | null;
  rolesUnavailable: string | null;
}

export interface SessionControlsApi {
  sessionControls(session: string | null, harness: string | null, catalog: boolean, project?: string | null): Promise<SessionControlState>;
  sessionControlsSet(session: string, selection: SessionControlSelection): Promise<string | null>;
}

export interface ModelCatalogApi {
  modelsSettingsStamp(project?: string | null): Promise<string>;
}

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

export type ControlKind = Exclude<SessionControlSelection['kind'], 'resetModel'>;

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

export function modelErrorText(error: unknown): string {
  const text = (error instanceof Error ? error.message : String(error)).trim()
    .replace(/^(?:Error: |Error invoking remote method '[^']+': )+/, '');
  const file = text.match(/\b(?:models|config)\.ya?ml\b/i)?.[0];
  const location = text.match(/\bline\s*:?\s*(\d+)(?:[,:\s]+col(?:umn)?\s*:?\s*(\d+))?/i)
    ?? text.match(/\b(?:models|config)\.ya?ml:(\d+)(?::(\d+))?/i);
  if (file && location) {
    const column = location[2] ? `, column ${location[2]}` : '';
    return `Check ${file} at line ${location[1]}${column} and the preceding line. Check indentation and spaces after colons.`;
  }
  if (/\bno default model selected\b/i.test(text)) {
    return 'No default model selected. Choose a model or configure a default in omp.';
  }
  const first = text.split(/[\r\n]/, 1)[0].trim();
  if (/\bapiKey\b|\bapi[_ ]key(?:[_ ]env)?["']?\s*[:=]/i.test(first)) {
    return 'Check the provider’s authentication in models.yml. For API key, enter an environment variable name, not a secret. Otherwise choose None or OAuth as supported by the server.';
  }
  if (!first || /\b(?:authorization|bearer|sk-|https?:\/\/)|!secret\b/i.test(first)) {
    return `Check provider settings and credentials in ${file ?? 'models.yml'}, then retry.`;
  }
  return first;
}
